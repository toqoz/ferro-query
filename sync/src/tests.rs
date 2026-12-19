use super::*;
use std::cell::{Cell, RefCell};
use whit_sqlite::{Config, Database};

// Deliberately no application types, schema, credentials or HTTP client.
const MESSAGES: Outbox<String, String> = Outbox::new("messages");
const STATUS: Outbox<String, String> = Outbox::new("status");

#[derive(Default)]
struct Sink {
    sent: RefCell<Vec<String>>,
    fail_apply: Cell<bool>,
    retry: Cell<bool>,
    reschedule: Cell<bool>,
    reject: Cell<bool>,
}

impl Push<String, String> for Sink {
    type Reply = ();
    type Error = Error;
    fn owner(&self) -> &str {
        "user"
    }
    fn prepare(&self, _: &Session<'_>, key: &String) -> SqlResult<Option<String>> {
        Ok(Some(format!("snapshot of {key}")))
    }
    fn apply(
        &self,
        tx: &Session<'_>,
        key: &String,
        _: &String,
        _: (),
        _: Revision,
    ) -> SqlResult<Decision<Error>> {
        if self.retry.replace(false) {
            return Ok(Decision::Retry);
        }
        tx.execute("INSERT INTO receipts(id) VALUES(?1)", params![key])?;
        if self.fail_apply.replace(false) {
            return Err(Error::Invalid("rollback"));
        }
        if self.reschedule.replace(false) {
            STATUS.schedule(tx, key.clone(), "user")?;
        }
        if self.reject.replace(false) {
            return Ok(Decision::Rejected);
        }
        Ok(Decision::Done)
    }
}

// A synchronous driver for these tests. Production has no runtime or
// transport trait to implement.
impl Outbox<String, String> {
    fn drain_from<S: Store<Error = Error>>(
        &self,
        store: &S,
        sink: &Sink,
        batch: &mut Batch,
    ) -> SqlResult<()> {
        let mut pending = self.deliveries(store, sink, batch);
        while let Some(delivery) = pending.next()? {
            sink.sent.borrow_mut().push(delivery.request().1.clone());
            delivery.settle(())?;
        }
        Ok(())
    }

    fn drain(&self, db: &Database, sink: &Sink, batch: &mut Batch) -> SqlResult<()> {
        let mut pending = self.deliveries(db, sink, batch);
        while let Some(delivery) = pending.next()? {
            sink.sent.borrow_mut().push(delivery.request().1.clone());
            delivery.settle(())?;
        }
        Ok(())
    }
}

impl Runner {
    fn run(&self, mut pass: impl FnMut(&mut Batch) -> SqlResult<()>) -> SqlResult<Batch> {
        let mut run = self.start();
        while let Some(batch) = run.next_push() {
            pass(batch)?;
        }
        Ok(std::mem::take(&mut run.batch))
    }
}

fn open(dir: &tempfile::TempDir) -> Database {
    Database::open(
        dir.path().join("test.db"),
        Config::default(),
        &[SCHEMA, "CREATE TABLE receipts(id TEXT)"],
    )
    .unwrap()
}

#[test]
fn independent_commands_and_coalesced_state_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.write(|tx| {
        MESSAGES.enqueue(tx, "a".into(), "user", &"first".into())?;
        MESSAGES.enqueue(tx, "b".into(), "user", &"second".into())?;
        STATUS.schedule(tx, "a".into(), "user")?;
        STATUS.schedule(tx, "a".into(), "user")
    })
    .unwrap();
    assert!(
        db.write(|tx| MESSAGES.schedule(tx, "a".into(), "user"))
            .is_err()
    );
    assert!(
        db.write(|tx| MESSAGES.enqueue(tx, "a".into(), "user", &"replace".into()))
            .is_err()
    );
    drop(db);
    let db = open(&dir);
    let sink = Sink::default();
    let batch = runner()
        .run(|batch| {
            MESSAGES.drain(&db, &sink, batch)?;
            STATUS.drain(&db, &sink, batch)
        })
        .unwrap();
    assert_eq!(batch.sent, 3);
    assert_eq!(*sink.sent.borrow(), ["first", "second", "snapshot of a"]);
}

#[test]
fn failed_apply_rolls_back_both_receipt_and_ack() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    db.write(|tx| MESSAGES.enqueue(tx, "a".into(), "user", &"once".into()))
        .unwrap();
    sink.fail_apply.set(true);
    let runner = runner();
    let run = || runner.run(|batch| MESSAGES.drain(&db, &sink, batch));
    assert!(run().is_err());
    assert_eq!(
        db.read(|tx| tx.one("SELECT count(*) FROM receipts", [], |r| r.get::<_, i64>(0)))
            .unwrap(),
        0
    );
    assert_eq!(run().unwrap().sent, 1);
    assert_eq!(*sink.sent.borrow(), ["once", "once"]);
    assert!(db.read(|tx| MESSAGES.keys(tx)).unwrap().is_empty());
}

#[test]
fn a_wake_does_not_spin_on_the_failed_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.write(|tx| {
        STATUS.schedule(tx, "a".into(), "user")?;
        STATUS.schedule(tx, "b".into(), "user")
    })
    .unwrap();
    let runner = runner();
    let sink = Sink::default();
    sink.retry.set(true);
    let mut wake = true;
    let batch = runner
        .run(|batch| {
            if std::mem::take(&mut wake) {
                runner.run(|_| -> SqlResult<()> { panic!("nested writer") })?;
            }
            STATUS.drain(&db, &sink, batch)
        })
        .unwrap();
    assert_eq!((batch.sent, batch.retried), (1, 1));
    assert_eq!(*sink.sent.borrow(), ["snapshot of a", "snapshot of b"]);
    assert_eq!(
        runner
            .run(|batch| STATUS.drain(&db, &sink, batch))
            .unwrap()
            .sent,
        1
    );
}

#[test]
fn schedule_inside_apply_survives_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    sink.reschedule.set(true);
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    let batch = runner()
        .run(|batch| STATUS.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!(batch.sent, 2);
}

#[test]
fn owner_cannot_change_before_the_first_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    assert!(
        db.write(|tx| STATUS.schedule(tx, "a".into(), "other"))
            .is_err()
    );
    assert_eq!(
        db.read(|tx| tx.one("SELECT revision FROM sync_outbox", [], |r| r
            .get::<_, i64>(0)))
            .unwrap(),
        1
    );
}

#[test]
fn ambiguous_result_blocks_the_frozen_revision_even_if_a_newer_one_is_queued() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    sink.retry.set(true);
    let mut wake = true;
    let batch = runner
        .run(|batch| {
            STATUS.drain(&db, &sink, batch)?;
            if std::mem::take(&mut wake) {
                db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))?;
                runner.run(|_| -> SqlResult<()> { panic!("nested writer") })?;
            }
            Ok::<_, Error>(())
        })
        .unwrap();
    assert_eq!((batch.sent, batch.retried), (0, 1));
    assert_eq!(sink.sent.borrow().len(), 1);
    let next = runner.run(|batch| STATUS.drain(&db, &sink, batch)).unwrap();
    assert_eq!(next.sent, 2);
}

#[test]
fn rejection_consumes_only_the_attempted_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    sink.reject.set(true);
    sink.reschedule.set(true);
    let batch = runner()
        .run(|batch| STATUS.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!((batch.rejected, batch.sent), (1, 1));
    assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
    db.write(|tx| STATUS.schedule(tx, "b".into(), "user"))
        .unwrap();
    sink.reject.set(true);
    let batch = runner()
        .run(|batch| STATUS.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!((batch.rejected, batch.sent), (1, 0));
    assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
}

#[test]
fn a_suspended_transport_holds_no_transaction_and_cancellation_replays() {
    use std::{
        future::{Future, pending},
        task::{Context, Waker},
    };
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    let mut task = Box::pin(async {
        let mut run = runner.start();
        let batch = run.next_push().unwrap();
        let mut pending_writes = STATUS.deliveries(&db, &sink, batch);
        let delivery = pending_writes.next()?.unwrap();
        assert_eq!(delivery.request().1, "snapshot of a");
        let reply = pending::<()>().await;
        delivery.settle(reply)
    });
    assert!(
        task.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    assert!(runner.start().next_push().is_none());
    drop(task);
    drop(db);
    let db = open(&dir);
    let frozen = db
        .read(|tx| {
            tx.one("SELECT frozen,revision FROM sync_outbox", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
        })
        .unwrap();
    assert_eq!(frozen, (1, 2));
    let batch = runner.run(|batch| STATUS.drain(&db, &sink, batch)).unwrap();
    assert_eq!(batch.sent, 2);
    assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
}

#[test]
fn an_abandoned_delivery_does_not_spin_or_block_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    db.write(|tx| {
        STATUS.schedule(tx, "a".into(), "user")?;
        STATUS.schedule(tx, "b".into(), "user")
    })
    .unwrap();
    let batch = runner
        .run(|batch| {
            let mut work = STATUS.deliveries(&db, &sink, batch);
            {
                let abandoned = work.next()?.unwrap();
                assert_eq!(abandoned.request().0, "a");
            }
            let other = work.next()?.unwrap();
            assert_eq!(other.request().0, "b");
            other.settle(())?;
            assert!(work.next()?.is_none());
            Ok(())
        })
        .unwrap();
    assert_eq!(batch.sent, 1);
    assert_eq!(db.read(|tx| STATUS.keys(tx)).unwrap(), ["a"]);
    assert_eq!(
        runner
            .run(|batch| STATUS.drain(&db, &sink, batch))
            .unwrap()
            .sent,
        1
    );
}

#[test]
fn async_reply_settles_the_frozen_request_before_a_new_revision() {
    use std::{
        future::{Future, poll_fn},
        task::{Context, Poll, Waker},
    };
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    let ready = Cell::new(false);
    let mut task = Box::pin(async {
        let mut run = runner.start();
        while let Some(batch) = run.next_push() {
            let mut work = STATUS.deliveries(&db, &sink, batch);
            while let Some(delivery) = work.next()? {
                let (key, request) = delivery.request();
                assert_eq!(key, "a");
                let reply = poll_fn(|_| {
                    if ready.get() {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                sink.sent.borrow_mut().push(request.clone());
                delivery.settle(reply)?;
            }
        }
        Ok::<_, Error>(run.batch.sent)
    });
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    assert!(runner.start().next_push().is_none());
    ready.set(true);
    assert!(matches!(task.as_mut().poll(&mut cx), Poll::Ready(Ok(2))));
    assert_eq!(sink.sent.borrow().len(), 2);
    assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
}

#[test]
fn pull_rejects_a_late_page_and_rolls_back_a_failed_import() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let stream = Pull::new("items");
    let aborted: SqlResult<()> = stream.commit(&db, 0, 3, |tx| {
        tx.execute("INSERT INTO receipts VALUES('partial')", [])?;
        Err(Error::Invalid("stop"))
    });
    assert!(aborted.is_err());
    assert_eq!(stream.position(&db).unwrap(), 0);
    assert_eq!(
        db.read(|tx| tx.one("SELECT count(*) FROM receipts", [], |r| r.get::<_, i64>(0)))
            .unwrap(),
        0
    );
    stream.commit(&db, 0, 7, |_| Ok(())).unwrap();
    assert!(
        stream
            .commit(&db, 0, 10, |_| -> SqlResult<()> {
                panic!("late page applied")
            })
            .is_err()
    );
    assert!(
        stream
            .commit(&db, 7, 6, |_| -> SqlResult<()> { panic!("backwards") })
            .is_err()
    );
    assert_eq!(stream.position(&db).unwrap(), 7);
    assert_eq!(Pull::new("other").position(&db).unwrap(), 0);
}

#[test]
fn a_failed_first_key_does_not_starve_later_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.write(|tx| {
        for i in 0..170 {
            STATUS.schedule(tx, i.to_string(), "user")?;
        }
        Ok(())
    })
    .unwrap();
    let runner = runner();
    let sink = Sink::default();
    sink.retry.set(true);
    let batch = runner.run(|batch| STATUS.drain(&db, &sink, batch)).unwrap();
    assert_eq!((batch.retried, batch.sent), (1, 169));
    assert_eq!(db.read(|tx| STATUS.keys(tx)).unwrap(), ["0"]);
}

#[test]
fn unknown_command_stays_frozen_until_a_compatible_reader_resumes_it() {
    const NEW: Outbox<String, String> =
        Outbox::new("messages").with_format(2, |_, bytes| serde_json::from_slice(bytes).ok());
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.write(|tx| {
        NEW.enqueue(tx, "a".into(), "user", &"future".into())?;
        MESSAGES.enqueue(tx, "b".into(), "user", &"known".into())
    })
    .unwrap();
    let sink = Sink::default();
    let batch = runner()
        .run(|batch| MESSAGES.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!((batch.unsupported, batch.sent, batch.retried), (1, 1, 0));
    assert_eq!(*sink.sent.borrow(), ["known"]);
    assert!(
        db.write(|tx| MESSAGES.enqueue(tx, "a".into(), "user", &"replacement".into()))
            .is_err()
    );
    assert!(
        !db.write(|tx| MESSAGES.cancel_pending(tx, "a".into()))
            .unwrap()
    );
    drop(db);
    let db = open(&dir);
    let batch = runner().run(|batch| NEW.drain(&db, &sink, batch)).unwrap();
    assert_eq!((batch.unsupported, batch.sent), (0, 1));
    assert_eq!(*sink.sent.borrow(), ["known", "future"]);
}

#[test]
fn asynchronous_pull_drains_concurrent_wakes_once_even_after_failure() {
    use std::{
        future::{Future, poll_fn},
        task::{Context, Poll, Waker},
    };
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    let attempts = Cell::new(0);
    let reads = Cell::new(0);
    let ready = Cell::new(false);
    let mut task = Box::pin(async {
        let mut run = runner.start();
        let mut result = Ok(());
        while let Some(step) = run.next_step() {
            match step {
                Step::Push(batch) => {
                    attempts.set(attempts.get() + 1);
                    STATUS.drain(&db, &sink, batch).unwrap();
                }
                Step::Pull(_) => {
                    reads.set(reads.get() + 1);
                    result = poll_fn(|_| {
                        if ready.get() {
                            Poll::Ready(Err("offline"))
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                }
            }
        }
        result
    });
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    db.write(|tx| STATUS.schedule(tx, "during pull".into(), "user"))
        .unwrap();
    for _ in 0..3 {
        assert!(runner.start().next_step().is_none());
    }
    ready.set(true);
    assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(Err("offline")));
    assert_eq!((attempts.get(), reads.get()), (2, 1));
    assert_eq!(*sink.sent.borrow(), ["snapshot of during pull"]);
    assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
    assert!(matches!(runner.start().next_step(), Some(Step::Push(_))));
}

#[test]
fn a_wake_during_pull_can_use_only_the_remaining_scans() {
    for (limit, expected) in [(1, (0, 1)), (2, (1, 0))] {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir);
        let sink = Sink::default();
        let runner = runner();
        let mut run = runner.start();
        run.limit_scans(limit);

        // Even an empty initial scan spends one unit of the budget.
        let Some(Step::Push(batch)) = run.next_step() else {
            panic!("missing initial push");
        };
        STATUS.drain(&db, &sink, batch).unwrap();
        assert!(matches!(run.next_step(), Some(Step::Pull(_))));
        db.write(|tx| STATUS.schedule(tx, "edit".into(), "user"))
            .unwrap();
        runner.notify();

        if limit == 2 {
            let Some(Step::Push(batch)) = run.next_step() else {
                panic!("the last scan should pick up the edit");
            };
            STATUS.drain(&db, &sink, batch).unwrap();
        }
        assert!(run.next_step().is_none());

        // A fresh run must be able to pick up any deferred work immediately.
        let next = runner.run(|batch| STATUS.drain(&db, &sink, batch)).unwrap();
        assert_eq!((run.batch.sent, next.sent), expected, "scan limit {limit}");
        assert_eq!(*sink.sent.borrow(), ["snapshot of edit"]);
        assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
    }
}

#[test]
fn scan_limit_bounds_an_ever_growing_queue_and_preserves_the_tail() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    let enqueue = |n: usize| {
        db.write(|tx| MESSAGES.enqueue(tx, n.to_string(), "user", &n.to_string()))
            .unwrap()
    };
    enqueue(0);
    let mut run = runner.start();
    run.limit_scans(3);
    let mut count = 0;
    while let Some(batch) = run.next_push() {
        let mut pending = MESSAGES.deliveries(&db, &sink, batch);
        while let Some(delivery) = pending.next().unwrap() {
            assert_eq!(delivery.request().0, &count.to_string());
            count += 1;
            assert!(count <= 3);
            enqueue(count);
            runner.notify();
            delivery.settle(()).unwrap();
        }
    }
    assert_eq!(count, 3);
    assert_eq!(db.read(|tx| MESSAGES.keys(tx)).unwrap(), ["3"]);
    assert_eq!(
        runner
            .run(|batch| MESSAGES.drain(&db, &sink, batch))
            .unwrap()
            .sent,
        1
    );
}

#[test]
fn checkpoint_survives_restart_and_is_not_inherited_by_a_new_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    {
        let mut batch = Batch::default();
        let mut pending = STATUS.deliveries(&db, &sink, &mut batch);
        let delivery = pending.next().unwrap().unwrap();
        assert_eq!(delivery.load_checkpoint::<String>(1).unwrap(), None);
        delivery.checkpoint(1, &"uploaded", |_| Ok(())).unwrap();
        assert!(delivery.load_checkpoint::<String>(2).is_err());
        assert!(delivery.checkpoint(2, &"overwrite", |_| Ok(())).is_err());
        db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
            .unwrap();
    }
    drop(db);
    let db = open(&dir);
    let mut batch = Batch::default();
    let mut pending = STATUS.deliveries(&db, &sink, &mut batch);
    let delivery = pending.next().unwrap().unwrap();
    assert_eq!(
        delivery.load_checkpoint::<String>(1).unwrap().as_deref(),
        Some("uploaded")
    );
    assert!(
        delivery
            .checkpoint(1, &"body", |_| Err(Error::Invalid("rollback")))
            .is_err()
    );
    assert_eq!(
        delivery.load_checkpoint::<String>(1).unwrap().as_deref(),
        Some("uploaded")
    );
    delivery.settle(()).unwrap();
    let next = pending.next().unwrap().unwrap();
    assert_eq!(next.load_checkpoint::<String>(1).unwrap(), None);
    next.settle(()).unwrap();
}

#[test]
fn corrupt_known_payload_is_isolated_without_losing_checkpoint_or_blocking_next_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.write(|tx| {
        for key in ["a", "b"] {
            MESSAGES.enqueue(tx, key.into(), "user", &key.to_owned())?;
        }
        tx.execute("UPDATE sync_outbox SET payload=x'ff',checkpoint=x'0102',checkpoint_version=1 WHERE target='a'", [])?;
        Ok(())
    }).unwrap();
    let mut batch = Batch::default();
    let sink = Sink::default();
    MESSAGES.drain(&db, &sink, &mut batch).unwrap();
    assert_eq!((batch.sent, batch.quarantined), (1, 1));
    assert_eq!(*sink.sent.borrow(), ["b"]);
    let data = db
        .read(|tx| {
            tx.one(
                "SELECT payload,checkpoint FROM sync_quarantine WHERE target='a'",
                [],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
        })
        .unwrap();
    assert_eq!(data, (vec![255], vec![1, 2]));
}

#[test]
fn a_continuously_growing_first_queue_cannot_starve_the_second() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    let enqueue = |n: usize| {
        db.write(|tx| MESSAGES.enqueue(tx, n.to_string(), "user", &n.to_string()))
            .unwrap()
    };
    let mut total = 0;
    enqueue(total);
    for round in 0..5 {
        db.write(|tx| STATUS.schedule(tx, round.to_string(), "user"))
            .unwrap();
        let mut run = runner.start();
        run.limit_scans(2);
        while let Some(batch) = run.next_push() {
            let mut work = MESSAGES.deliveries(&db, &sink, batch);
            while let Some(delivery) = work.next().unwrap() {
                total += 1;
                assert!(total <= 2 * (round + 1));
                enqueue(total);
                delivery.settle(()).unwrap();
            }
            STATUS.drain(&db, &sink, batch).unwrap();
        }
        assert_eq!(run.batch.sent, 3);
        assert!(run.batch.exhausted());
        assert!(db.read(|tx| STATUS.keys(tx)).unwrap().is_empty());
    }
    assert_eq!(total, 10);
}

#[test]
fn an_exact_empty_scan_is_drained_unless_a_wake_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    for wake in [false, true] {
        let mut run = runner.start();
        run.limit_scans(1);
        STATUS.drain(&db, &sink, run.next_push().unwrap()).unwrap();
        assert!(!run.batch.exhausted());
        if wake {
            assert!(!runner.start().owns());
        }
        assert!(run.next_push().is_none());
        assert_eq!(run.batch.exhausted(), wake);
        assert!(runner.start().owns());
    }
}

#[test]
fn reopening_a_scan_cannot_reset_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let runner = runner();
    for limit in [0, 1] {
        let mut run = runner.start();
        run.limit_scans(limit);
        let batch = run.next_push().unwrap();
        let sink = Sink::default();
        STATUS.drain(&db, &sink, batch).unwrap();
        assert_eq!(batch.exhausted(), limit == 0);
        Outbox::<String, String>::new("status")
            .drain(&db, &sink, batch)
            .unwrap();
        assert!(batch.exhausted());
    }
}

/// Every reading of this clock is an hour after the previous one, so a
/// retry is always due by the next run.
fn tick() -> std::time::Instant {
    use std::sync::atomic::{AtomicU64, Ordering};
    static HOURS: AtomicU64 = AtomicU64::new(0);
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let hours = HOURS.fetch_add(1, Ordering::Relaxed);
    *START.get_or_init(std::time::Instant::now) + std::time::Duration::from_secs(3600 * hours)
}

fn runner() -> Runner {
    Runner::with_clock(Default::default(), std::sync::Arc::new(tick))
}

fn counted(dir: &tempfile::TempDir) -> (Database, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = count.clone();
    let db = open(dir).on_signal::<OutboxScheduled>(move || {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    (db, count)
}

fn signals(count: &std::sync::atomic::AtomicUsize) -> usize {
    count.swap(0, std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn schedule_with_commits_the_write_and_its_sync_together() {
    let dir = tempfile::tempdir().unwrap();
    let (db, count) = counted(&dir);
    let id = STATUS
        .schedule_with(&db, "user", |tx| {
            tx.execute("INSERT INTO receipts(id) VALUES('a')", [])?;
            Ok(("a".len(), "a".to_string()))
        })
        .unwrap();
    assert_eq!(id, 1);
    assert_eq!(signals(&count), 1);
    // A failing write schedules nothing, and a failing schedule undoes the write.
    assert!(
        STATUS
            .schedule_with(&db, "user", |tx| {
                tx.execute("INSERT INTO receipts(id) VALUES('b')", [])?;
                Err::<((), String), _>(Error::Invalid("cancel"))
            })
            .is_err()
    );
    assert!(
        STATUS
            .schedule_with(&db, "other", |tx| {
                tx.execute("INSERT INTO receipts(id) VALUES('c')", [])?;
                Ok(((), "a".to_string()))
            })
            .is_err()
    );
    assert_eq!(signals(&count), 0);
    db.read(|tx| {
        assert_eq!(STATUS.keys(tx)?, ["a"]);
        let ids: Vec<String> = tx.query("SELECT id FROM receipts", [], |r| r.get(0))?;
        assert_eq!(ids, ["a"]);
        Ok(())
    })
    .unwrap();
}

#[test]
fn enqueue_with_requires_a_request_and_rejects_duplicate_operations() {
    let dir = tempfile::tempdir().unwrap();
    let (db, count) = counted(&dir);
    MESSAGES
        .enqueue_with(&db, "user", "op-1".into(), |tx| {
            tx.execute("INSERT INTO receipts(id) VALUES('invite')", [])?;
            Ok(((), "send invite".to_string()))
        })
        .unwrap();
    assert!(
        MESSAGES
            .enqueue_with(&db, "user", "op-1".into(), |tx| {
                tx.execute("INSERT INTO receipts(id) VALUES('duplicate')", [])?;
                Ok(((), "send again".to_string()))
            })
            .is_err()
    );
    assert_eq!(signals(&count), 1);
    let sink = Sink::default();
    let batch = runner()
        .run(|batch| MESSAGES.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!(batch.sent, 1);
    assert_eq!(*sink.sent.borrow(), ["send invite"]);
    let ids: Vec<String> = db
        .read(|tx| tx.query("SELECT id FROM receipts ORDER BY rowid", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(ids, ["invite", "op-1"]);
}

#[test]
fn only_new_work_signals_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let (db, count) = counted(&dir);
    db.write(|tx| {
        for i in 0..100 {
            STATUS.schedule(tx, i.to_string(), "user")?;
        }
        MESSAGES.enqueue(tx, "m".into(), "user", &"hello".into())
    })
    .unwrap();
    assert_eq!(signals(&count), 1);
    db.write(|tx| STATUS.cancel_pending(tx, "0".into()))
        .unwrap();
    assert_eq!(signals(&count), 0);

    // Preparing, checkpointing and acknowledging also write sync_outbox.
    let sink = Sink::default();
    let mut batch = Batch::default();
    let mut pending = MESSAGES.deliveries(&db, &sink, &mut batch);
    let delivery = pending.next().unwrap().unwrap();
    delivery.checkpoint(1, &"halfway", |_| Ok(())).unwrap();
    delivery.settle(()).unwrap();
    drop(pending);
    let batch = runner()
        .run(|batch| STATUS.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!(batch.sent, 99);
    assert_eq!(signals(&count), 0);

    // New work registered while applying a reply does signal.
    db.write(|tx| MESSAGES.enqueue(tx, "n".into(), "user", &"again".into()))
        .unwrap();
    signals(&count);
    sink.reschedule.set(true);
    runner()
        .run(|batch| MESSAGES.drain(&db, &sink, batch))
        .unwrap();
    assert_eq!(signals(&count), 1);
}

#[test]
fn a_delivery_removed_by_a_pull_leaves_no_retry_behind() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    let retries = || runner.retries.0.lock().unwrap().len();
    for round in 0..100 {
        let key = format!("note-{round}");
        db.write(|tx| MESSAGES.schedule(tx, key.clone(), "user"))
            .unwrap();
        sink.retry.set(true);
        runner.run(|b| MESSAGES.drain(&db, &sink, b)).unwrap();
        assert_eq!(retries(), 1, "round {round}");
        // The server removed it, and a pull imports that.
        db.write(|tx| tx.execute("DELETE FROM sync_outbox WHERE target=?1", params![key]))
            .unwrap();
        // The next full scan of the queue no longer sees it.
        runner.run(|b| MESSAGES.drain(&db, &sink, b)).unwrap();
        assert_eq!(retries(), 0, "round {round}");
    }
}

#[test]
fn a_scan_of_one_queue_keeps_the_retries_of_another() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    db.write(|tx| STATUS.schedule(tx, "a".into(), "user"))
        .unwrap();
    sink.retry.set(true);
    runner.run(|b| STATUS.drain(&db, &sink, b)).unwrap();
    assert_eq!(runner.retries.0.lock().unwrap().len(), 1);
    runner.run(|b| MESSAGES.drain(&db, &sink, b)).unwrap();
    assert_eq!(runner.retries.0.lock().unwrap().len(), 1);
}

/// Counts reads, to check how much a scan asks of the database.
struct Counting<'a> {
    db: &'a Database,
    reads: Cell<usize>,
}

impl Store for Counting<'_> {
    type Error = Error;
    fn read<T>(&self, f: impl FnOnce(&Session<'_>) -> SqlResult<T>) -> SqlResult<T> {
        self.reads.set(self.reads.get() + 1);
        Store::read(self.db, f)
    }
    fn write<T>(&self, f: impl FnOnce(&Session<'_>) -> SqlResult<T>) -> SqlResult<T> {
        Store::write(self.db, f)
    }
}

#[test]
fn forgetting_removed_retries_does_not_query_each_one() {
    const ROWS: usize = 512;
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let sink = Sink::default();
    let runner = runner();
    db.write(|tx| {
        for i in 0..ROWS {
            MESSAGES.schedule(tx, format!("note-{i}"), "user")?;
        }
        Ok(())
    })
    .unwrap();
    runner
        .run(|batch| {
            let mut pending = MESSAGES.deliveries(&db, &sink, batch);
            while let Some(delivery) = pending.next()? {
                sink.retry.set(true);
                delivery.settle(())?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(runner.retries.0.lock().unwrap().len(), ROWS);
    // A pull removes every one of them.
    db.write(|tx| tx.execute("DELETE FROM sync_outbox", []))
        .unwrap();
    let store = Counting {
        db: &db,
        reads: Cell::new(0),
    };
    runner
        .run(|b| MESSAGES.drain_from(&store, &sink, b))
        .unwrap();
    assert_eq!(runner.retries.0.lock().unwrap().len(), 0);
    // The boundary and one empty page, not one query per removed row.
    assert!(store.reads.get() <= 2, "{} reads", store.reads.get());
}
