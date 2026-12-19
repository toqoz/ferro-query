#![cfg(feature = "tracing")]

use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{Decision, Outbox, Pull, Push, Revision, Runner, Step};

struct Transport;
impl Push<String, String> for Transport {
    type Error = Error;
    type Reply = bool;

    fn owner(&self) -> &str {
        "private-owner"
    }
    fn prepare(&self, _: &Session<'_>, _: &String) -> Result<Option<String>, Error> {
        unreachable!("immutable commands are already frozen")
    }
    fn apply(
        &self,
        _: &Session<'_>,
        _: &String,
        _: &String,
        accepted: bool,
        _: Revision,
    ) -> Result<Decision<Error>, Error> {
        Ok(if accepted {
            Decision::Done
        } else {
            Decision::Retry
        })
    }
}

#[test]
fn traces_cross_transport_without_exposing_payloads_or_leaking_context() {
    use std::sync::{Arc, Mutex};
    use whit_tracing::http::{Method, Request, Response};
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(
        dir.path().join("private-db"),
        Config::default(),
        &[whit_sync::SCHEMA],
    )
    .unwrap();
    let sink = Transport;
    let runner = runner();
    let output = Capture::default();
    let writer = output.clone();
    let subscriber = whit_tracing::detailed_subscriber(move || writer.clone());
    tracing::subscriber::with_default(subscriber, || {
        let queue = Outbox::<String, String>::new("private-queue");
        db.write(|tx| {
            queue.enqueue(
                tx,
                "private-id".into(),
                "private-owner",
                &"private-request".into(),
            )
        })
        .unwrap();
        let mut run = runner.start();
        assert!(!runner.start().owns());
        while let Some(step) = run.next_step() {
            match step {
                Step::Push(batch) => {
                    let mut work = queue.deliveries(&db, &sink, batch);
                    if let Some(delivery) = work.next().unwrap() {
                        assert!(tracing::Span::current().id().is_none());
                        delivery.span().in_scope(|| {
                            Request::new(Method::Post, "send")
                                .send(|| (), |_| Response::status(503));
                        });
                        delivery
                            .checkpoint(1, &"private-checkpoint", |_| Ok(()))
                            .unwrap();
                        delivery.settle(false).unwrap();
                    }
                }
                Step::Pull(_) => {
                    let pull = Pull::new("private-stream");
                    run.span()
                        .in_scope(|| pull.commit(&db, 0, 1, |_| Ok(())))
                        .unwrap();
                }
            }
        }
        assert_eq!(run.batch.retried, 1);
        {
            let mut run = runner.start();
            let mut work = queue.deliveries(&db, &sink, run.next_push().unwrap());
            let _abandoned = work.next().unwrap().unwrap();
        }
        let mut run = runner.start();
        while let Some(batch) = run.next_push() {
            let mut work = queue.deliveries(&db, &sink, batch);
            while let Some(delivery) = work.next().unwrap() {
                delivery.settle(true).unwrap();
            }
        }
        assert_eq!(run.batch.sent, 1);
        for wake in [false, true] {
            let mut limited = runner.start();
            limited.limit_scans(1);
            let batch = limited.next_push().unwrap();
            assert!(
                queue
                    .deliveries(&db, &sink, batch)
                    .next()
                    .unwrap()
                    .is_none()
            );
            if wake {
                runner.notify();
            }
            assert!(limited.next_push().is_none());
            assert_eq!(limited.batch.exhausted(), wake);
        }
        assert!(tracing::Span::current().id().is_none());
    });
    let log = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    for fields in [
        &["sync.run", "sync.push", "sync.delivery", "http.client"][..],
        &["sync.run", "sync.pull", "sync.pull.commit", "committed"],
        &["sync.coalesced"],
        &["sync.run", r#"end="scan_limit""#],
        &["sync.run", r#"end="drained""#, "sent=0"],
        &["sync.push", r#"trigger="wake""#],
        &["sync.delivery", r#"outcome="retry""#],
        &["sync.delivery", r#"outcome="abandoned""#],
        &["sync.delivery", r#"outcome="sent""#],
        &["sync.run", r#"end="interrupted""#],
        &["sync.run", r#"end="drained""#, "sent=1"],
    ] {
        assert!(
            log.lines()
                .any(|line| fields.iter().all(|field| line.contains(field))),
            "missing {fields:?}: {log}"
        );
    }
    assert!(!log.contains("private"), "{log}");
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
