//! Simulated time only: no test here sleeps or reads the clock after setup.
use std::time::{Duration, Instant};
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Backoff, Decision, Driver, Event, Failure, Job, Next, Outbox, Pull, Push, PushReport, Report,
    Revision, Runner, SCHEMA, Step, StepFailure,
};

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

fn done() -> Report {
    Report {
        push: PushReport {
            progressed: true,
            exhausted: false,
        },
        ..Report::default()
    }
}

/// A push that ended early.
fn failed(failure: Failure) -> Report {
    Report::default().failed(StepFailure::Push(failure))
}

/// A sync whose push finished and whose pull ended early.
fn pull_failed(failure: Failure) -> Report {
    done().failed(StepFailure::Pull(failure))
}

#[track_caller]
fn push(driver: &mut Driver, now: Instant) -> Job {
    match driver.poll(now) {
        Next::Push(job) => job,
        next => panic!("expected a push, got {next:?}"),
    }
}

#[track_caller]
fn sync(driver: &mut Driver, now: Instant) -> Job {
    match driver.poll(now) {
        Next::Sync(job) => job,
        next => panic!("expected a sync, got {next:?}"),
    }
}

#[test]
fn a_write_during_a_job_is_not_lost() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    assert!(driver.is_syncing());
    driver.on_event(Event::Scheduled, t);
    // One job at a time.
    assert_eq!(driver.poll(t), Next::Idle);
    driver.on_event(Event::Completed(job, done()), t + SECOND);
    assert!(!driver.is_syncing());
    let job = push(&mut driver, t + SECOND);
    driver.on_event(Event::Completed(job, done()), t + SECOND);
    assert_eq!(driver.poll(t + SECOND), Next::Idle);
}

#[test]
fn a_write_during_a_failing_job_still_pushes_at_once() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Scheduled, t);
    // Whatever the old job reports afterwards, the new write does not wait.
    driver.on_event(Event::Completed(job, failed(Failure::Transient)), t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, failed(Failure::Transient)), t);
    // The failed job itself keeps backing off.
    assert_eq!(driver.poll(t), Next::WaitUntil(t + 2 * SECOND));

    // Same with a failed delivery instead of a failed job.
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Scheduled, t);
    let retry = Report {
        next_retry: Some(t + SECOND),
        ..Report::default()
    };
    driver.on_event(Event::Completed(job, retry), t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, retry), t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    push(&mut driver, t + SECOND);
}

#[test]
fn a_failed_pull_does_not_rerun_on_new_writes() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Refresh, t);
    let job = sync(&mut driver, t);
    driver.on_event(Event::Completed(job, pull_failed(Failure::Transient)), t);
    driver.on_event(Event::Scheduled, t);
    // New work pushes only. The pull waits for its own deadline.
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, done()), t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    let job = sync(&mut driver, t + SECOND);
    driver.on_event(
        Event::Completed(job, pull_failed(Failure::Transient)),
        t + SECOND,
    );
    assert_eq!(driver.poll(t + SECOND), Next::WaitUntil(t + 3 * SECOND));
    // Returning to the foreground retries it now.
    driver.on_event(Event::Resumed, t + 2 * SECOND);
    let job = sync(&mut driver, t + 2 * SECOND);
    driver.on_event(Event::Completed(job, done().pulled()), t + 2 * SECOND);
    assert_eq!(driver.poll(t + 2 * SECOND), Next::Idle);
}

#[test]
fn a_stale_unauthorized_does_not_stop_new_credentials() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Authorized, t);
    driver.on_event(Event::Completed(job, failed(Failure::Unauthorized)), t);
    assert!(!driver.is_unauthorized());
    let job = push(&mut driver, t);
    // The new credentials can be refused too.
    driver.on_event(Event::Completed(job, failed(Failure::Unauthorized)), t);
    assert!(driver.is_unauthorized());
    driver.on_event(Event::Scheduled, t);
    assert_eq!(driver.poll(t + 3600 * SECOND), Next::Idle);
    driver.on_event(Event::Authorized, t);
    push(&mut driver, t);
}

#[test]
fn a_duplicate_completion_does_not_end_the_next_job() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let first = push(&mut driver, t);
    driver.on_event(Event::Completed(first, done()), t);
    driver.on_event(Event::Scheduled, t);
    let second = push(&mut driver, t);
    driver.on_event(Event::Completed(first, done()), t);
    assert!(driver.is_syncing());
    driver.on_event(Event::Completed(second, failed(Failure::Transient)), t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    push(&mut driver, t + SECOND);
}

#[test]
fn outcomes_choose_between_continuing_and_backing_off() {
    let t = Instant::now();
    let mut driver = Driver::default();
    let mut finish = |report: Report| {
        driver.on_event(Event::Wake, t);
        let job = push(&mut driver, t);
        driver.on_event(Event::Completed(job, report), t);
        let next = driver.poll(t);
        if let Next::Push(job) = next {
            driver.on_event(Event::Completed(job, done()), t);
        }
        next
    };
    assert_eq!(finish(done()), Next::Idle);
    // A budgeted pass that made progress continues at once.
    let budget = Report {
        push: PushReport {
            progressed: true,
            exhausted: true,
        },
        ..done()
    };
    assert!(matches!(finish(budget), Next::Push(_)));
    // A spent budget without progress backs off, and keeps backing off.
    let stuck = Report {
        push: PushReport {
            progressed: false,
            exhausted: true,
        },
        ..Report::default()
    };
    assert_eq!(finish(stuck), Next::WaitUntil(t + SECOND));
    assert_eq!(finish(stuck), Next::WaitUntil(t + 2 * SECOND));
    // An interruption repeats the job without a penalty.
    assert!(matches!(
        finish(failed(Failure::Interrupted)),
        Next::Push(_)
    ));
}

#[test]
fn an_outage_holds_back_new_work_until_resumed() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, failed(Failure::Outage)), t);
    driver.on_event(Event::Scheduled, t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    let job = push(&mut driver, t + SECOND);
    driver.on_event(Event::Completed(job, failed(Failure::Outage)), t + SECOND);
    assert_eq!(driver.poll(t + SECOND), Next::WaitUntil(t + 3 * SECOND));
    driver.on_event(Event::Resumed, t + 2 * SECOND);
    push(&mut driver, t + 2 * SECOND);
}

#[test]
fn a_failed_pull_does_not_hold_back_unfinished_pushes() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Refresh, t);
    let job = sync(&mut driver, t);
    // The push ran out of budget with work left, then the pull failed.
    let report = Report {
        push: PushReport {
            progressed: true,
            exhausted: true,
        },
        ..Report::default()
    }
    .failed(StepFailure::Pull(Failure::Transient));
    driver.on_event(Event::Completed(job, report), t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, done()), t);
    // Only the pull waits for its backoff.
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
}

#[test]
fn an_outage_from_before_reconnecting_retries_once_at_once() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Resumed, t);
    driver.on_event(Event::Completed(job, failed(Failure::Outage)), t);
    let job = push(&mut driver, t);
    // The new connection fails too: now the outage holds.
    driver.on_event(Event::Completed(job, failed(Failure::Outage)), t);
    driver.on_event(Event::Scheduled, t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
}

#[test]
fn resuming_during_a_pull_retry_resets_its_backoff() {
    let t = Instant::now();
    let mut driver = Driver::default();
    let mut now = t;
    driver.on_event(Event::Refresh, now);
    for _ in 0..9 {
        let job = match driver.poll(now) {
            Next::Sync(job) => job,
            Next::WaitUntil(at) => {
                now = at;
                sync(&mut driver, now)
            }
            next => panic!("expected a sync, got {next:?}"),
        };
        driver.on_event(Event::Completed(job, pull_failed(Failure::Transient)), now);
    }
    let Next::WaitUntil(at) = driver.poll(now) else {
        panic!("the pull should back off");
    };
    now = at;
    let job = sync(&mut driver, now);
    // Reconnecting while the tenth attempt runs.
    driver.on_event(Event::Resumed, now);
    driver.on_event(Event::Completed(job, pull_failed(Failure::Transient)), now);
    let job = push(&mut driver, now);
    driver.on_event(Event::Completed(job, done()), now);
    // The failures before reconnecting no longer count.
    assert_eq!(driver.poll(now), Next::WaitUntil(now + SECOND));
}

#[test]
fn a_held_back_pull_waits_for_the_next_refresh() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Refresh, t);
    let job = sync(&mut driver, t);
    // The host skipped the pull on purpose, for example while a request
    // in a newer format is queued. Nothing failed.
    driver.on_event(Event::Completed(job, done()), t);
    assert_eq!(driver.poll(t), Next::Idle);
    // New work still pushes, without pulling.
    driver.on_event(Event::Scheduled, t);
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, done()), t);
    assert_eq!(driver.poll(t), Next::Idle);
    // The next refresh asks for the pull again.
    driver.on_event(Event::Refresh, t + SECOND);
    sync(&mut driver, t + SECOND);
}

#[test]
fn a_held_back_refresh_drops_the_pending_pull_retry() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Refresh, t);
    let job = sync(&mut driver, t);
    driver.on_event(Event::Completed(job, pull_failed(Failure::Transient)), t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    // A manual refresh before that deadline holds its pull back.
    driver.on_event(Event::Refresh, t + SECOND / 2);
    let job = sync(&mut driver, t + SECOND / 2);
    driver.on_event(Event::Completed(job, done()), t + SECOND / 2);
    // The old deadline no longer starts a sync.
    assert_eq!(driver.poll(t + 2 * SECOND), Next::Idle);
}

#[test]
fn a_held_back_pull_forgets_earlier_failures() {
    let t = Instant::now();
    let mut driver = Driver::default();
    let mut now = t;
    driver.on_event(Event::Refresh, now);
    for _ in 0..9 {
        let job = match driver.poll(now) {
            Next::Sync(job) => job,
            Next::WaitUntil(at) => {
                now = at;
                sync(&mut driver, now)
            }
            next => panic!("expected a sync, got {next:?}"),
        };
        driver.on_event(Event::Completed(job, pull_failed(Failure::Transient)), now);
    }
    // A refresh whose pull is held back ends the retries.
    driver.on_event(Event::Refresh, now);
    let job = sync(&mut driver, now);
    driver.on_event(Event::Completed(job, done()), now);
    // The next refresh fails once and waits only the first backoff.
    driver.on_event(Event::Refresh, now);
    let job = sync(&mut driver, now);
    driver.on_event(Event::Completed(job, pull_failed(Failure::Transient)), now);
    assert_eq!(driver.poll(now), Next::WaitUntil(now + SECOND));
}

#[test]
fn backoff_doubles_up_to_its_maximum() {
    let t = Instant::now();
    let backoff = Backoff::new(Duration::from_nanos(1), Duration::from_secs(300)).unwrap();
    assert_eq!(backoff.after(t, 3), t + Duration::from_nanos(4));
    assert_eq!(backoff.after(t, 64), t + Duration::from_secs(300));
    assert_eq!(backoff.after(t, u32::MAX), t + Duration::from_secs(300));
}

#[test]
fn backoff_rejects_settings_that_spin_or_overflow() {
    assert!(Backoff::new(Duration::ZERO, SECOND).is_err());
    assert!(Backoff::new(2 * SECOND, SECOND).is_err());
    assert!(Backoff::new(SECOND, Duration::MAX).is_err());
    let backoff = Backoff::new(SECOND, Backoff::LIMIT).unwrap();
    let t = Instant::now();
    assert_eq!(backoff.after(t, 1), t + SECOND);
    assert_eq!(backoff.after(t, u32::MAX), t + Backoff::LIMIT);
}

struct Sink;
impl Push<String, String> for Sink {
    type Error = Error;
    type Reply = bool;
    fn owner(&self) -> &str {
        "user"
    }
    fn prepare(&self, _: &Session<'_>, key: &String) -> Result<Option<String>, Error> {
        Ok(Some(key.clone()))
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

const NOTES: Outbox<String, String> = Outbox::new("notes");

/// Runs every job at once and records each send with its virtual time.
struct Host {
    db: Database,
    runner: Runner,
    driver: Driver,
    start: Instant,
    clock: std::sync::Arc<std::sync::Mutex<Instant>>,
    sent: Vec<(String, Duration)>,
    attempts: Vec<(String, Duration)>,
}

impl Host {
    fn new(dir: &tempfile::TempDir) -> Self {
        Self::with_migrations(dir, &[SCHEMA])
    }

    fn with_migrations(dir: &tempfile::TempDir, migrations: &[&str]) -> Self {
        let start = Instant::now();
        let clock = std::sync::Arc::new(std::sync::Mutex::new(start));
        let time = clock.clone();
        Self {
            db: Database::open(dir.path().join("test.db"), Config::default(), migrations).unwrap(),
            runner: Runner::with_clock(
                Backoff::default(),
                std::sync::Arc::new(move || *time.lock().unwrap()),
            ),
            driver: Driver::default(),
            start,
            clock,
            sent: Vec::new(),
            attempts: Vec::new(),
        }
    }

    fn write(&mut self, key: &str, at: Duration) {
        self.db
            .write(|tx| NOTES.schedule(tx, key.into(), "user"))
            .unwrap();
        self.driver.on_event(Event::Scheduled, self.start + at);
    }

    /// Run jobs until the driver waits, with `accept` deciding each reply.
    fn settle(&mut self, at: Duration, accept: impl Fn(&str) -> bool) -> Next {
        let now = self.start + at;
        *self.clock.lock().unwrap() = now;
        let mut stalled = false;
        loop {
            let job = match self.driver.poll(now) {
                Next::Push(job) => job,
                next => return next,
            };
            // No other writes, wakes or clock advances occur in this loop.
            assert!(!stalled, "repeated a push without progress at {at:?}");
            let mut run = self.runner.start();
            while let Some(batch) = run.next_push() {
                let mut pending = NOTES.deliveries(&self.db, &Sink, batch);
                while let Some(delivery) = pending.next().unwrap() {
                    let key = delivery.request().0.clone();
                    let accepted = accept(&key);
                    self.attempts.push((key.clone(), at));
                    if accepted {
                        self.sent.push((key, at));
                    }
                    delivery.settle(accepted).unwrap();
                }
            }
            let report = Report::from_batch(&run.batch);
            stalled = !report.push.progressed;
            self.driver.on_event(Event::Completed(job, report), now);
        }
    }
}

#[test]
fn a_remote_removal_retires_only_the_deleted_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    let t = host.start;
    host.write("a", Duration::ZERO);
    assert_eq!(
        host.settle(Duration::ZERO, |_| false),
        Next::WaitUntil(t + SECOND)
    );
    host.write("b", SECOND / 2);
    assert_eq!(
        host.settle(SECOND / 2, |_| false),
        Next::WaitUntil(t + SECOND)
    );

    // A confirmed remote deletion supersedes a frozen request during import.
    let removed = Pull::new("notes")
        .commit(&host.db, 0, 1, |tx| {
            tx.execute(
                "DELETE FROM sync_outbox WHERE queue='notes' AND target='a' AND frozen IS NOT NULL",
                [],
            )
        })
        .unwrap();
    assert_eq!(removed, 1);

    // An empty scan at A's old deadline is fine. B keeps its own deadline.
    let due = SECOND + SECOND / 2;
    assert_eq!(
        host.settle(SECOND, |_| panic!("premature delivery")),
        Next::WaitUntil(t + due)
    );
    assert_eq!(host.settle(due, |_| true), Next::Idle);
    assert_eq!(host.sent, [("b".into(), due)]);
}

#[test]
fn a_rolled_back_acknowledgement_observes_the_job_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::with_migrations(
        &dir,
        &[
            SCHEMA,
            "CREATE TRIGGER fail_ack BEFORE DELETE ON sync_outbox
             BEGIN SELECT RAISE(ABORT, 'cannot save acknowledgement'); END",
        ],
    );
    host.write("a", Duration::ZERO);
    let due = host.start + SECOND;
    assert_eq!(host.settle(Duration::ZERO, |_| false), Next::WaitUntil(due));
    *host.clock.lock().unwrap() = due;
    let job = push(&mut host.driver, due);
    let mut run = host.runner.start();
    let mut pending = NOTES.deliveries(&host.db, &Sink, run.next_push().unwrap());
    let delivery = pending.next().unwrap().unwrap();
    // The server accepted the retry. SQLite cannot acknowledge it locally.
    assert!(delivery.settle(true).is_err());
    let report = Report::from_batch(&run.batch).failed(StepFailure::Push(Failure::Transient));
    drop(run);
    host.driver.on_event(Event::Completed(job, report), due);
    assert_eq!(host.driver.poll(due), Next::WaitUntil(due + SECOND));
}

#[test]
fn a_push_failing_before_the_scan_cannot_reuse_its_wakeup() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    host.write("a", Duration::ZERO);
    let due = host.start + SECOND;
    assert_eq!(host.settle(Duration::ZERO, |_| false), Next::WaitUntil(due));
    *host.clock.lock().unwrap() = due;
    let job = push(&mut host.driver, due);
    let mut run = host.runner.start();
    // A transient error prevents the step from even opening the queue.
    let batch = run.next_push().unwrap();
    let report = Report::from_batch(batch).failed(StepFailure::Push(Failure::Transient));
    drop(run);
    host.driver.on_event(Event::Completed(job, report), due);
    assert_eq!(host.driver.poll(due), Next::WaitUntil(due + SECOND));
    assert_eq!(host.settle(2 * SECOND, |_| true), Next::Idle);
    assert_eq!(host.sent, [("a".into(), 2 * SECOND)]);
}

#[test]
fn a_retry_that_becomes_due_during_pull_still_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    let t = host.start;
    host.write("a", Duration::ZERO);
    assert_eq!(
        host.settle(Duration::ZERO, |_| false),
        Next::WaitUntil(t + SECOND)
    );
    let now = t + SECOND / 2;
    *host.clock.lock().unwrap() = now;
    host.driver.on_event(Event::Refresh, now);
    let job = sync(&mut host.driver, now);
    let mut run = host.runner.start();
    while let Some(step) = run.next_step() {
        match step {
            Step::Push(batch) => assert!(
                NOTES
                    .deliveries(&host.db, &Sink, batch)
                    .next()
                    .unwrap()
                    .is_none()
            ),
            Step::Pull(_) => *host.clock.lock().unwrap() = t + 2 * SECOND,
        }
    }
    let report = Report::from_batch(&run.batch).pulled();
    drop(run);
    host.driver
        .on_event(Event::Completed(job, report), t + 2 * SECOND);
    assert_eq!(host.settle(2 * SECOND, |_| true), Next::Idle);
    assert_eq!(host.sent, [("a".into(), 2 * SECOND)]);
}

#[test]
fn a_push_after_pull_in_the_same_run_keeps_an_attempted_delivery_due() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    let t = host.start;
    host.db
        .write(|tx| NOTES.schedule(tx, "a".into(), "user"))
        .unwrap();
    host.driver.on_event(Event::Refresh, t);
    let job = sync(&mut host.driver, t);
    let mut run = host.runner.start();
    while let Some(step) = run.next_step() {
        match step {
            Step::Push(batch) => {
                let mut pending = NOTES.deliveries(&host.db, &Sink, batch);
                while let Some(delivery) = pending.next().unwrap() {
                    let key = delivery.request().0.clone();
                    // "a" fails and may retry after a second. "b" succeeds.
                    let accepted = key == "b";
                    delivery.settle(accepted).unwrap();
                    if accepted {
                        host.sent.push((key, 2 * SECOND));
                    }
                }
            }
            Step::Pull(_) => {
                // A slow pull passes the deadline of "a", and a write
                // during it asks the same run for another push.
                *host.clock.lock().unwrap() = t + 2 * SECOND;
                host.db
                    .write(|tx| NOTES.schedule(tx, "b".into(), "user"))
                    .unwrap();
                host.runner.notify();
            }
        }
    }
    let report = Report::from_batch(&run.batch).pulled();
    drop(run);
    assert_eq!(host.sent, [("b".into(), 2 * SECOND)]);
    // "a" was blocked in that run, so its alarm still starts a job.
    host.driver
        .on_event(Event::Completed(job, report), t + 2 * SECOND);
    assert_eq!(host.settle(2 * SECOND, |_| true), Next::Idle);
    assert_eq!(
        host.sent,
        [("b".into(), 2 * SECOND), ("a".into(), 2 * SECOND)]
    );
}

#[test]
fn new_writes_do_not_resend_a_failing_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    host.write("a", Duration::ZERO);
    host.settle(Duration::ZERO, |key| key != "a");
    for i in 1..=10 {
        let at = 20 * i * MS;
        host.write(&format!("n{i}"), at);
        assert_eq!(
            host.settle(at, |key| key != "a"),
            Next::WaitUntil(host.start + SECOND)
        );
    }
    let a = host.attempts.iter().filter(|(k, _)| k == "a").count();
    assert_eq!(a, 1);
    assert_eq!(host.sent.len(), 10);
    // At its deadline "a" is tried again, then backs off further.
    assert_eq!(
        host.settle(SECOND, |key| key != "a"),
        Next::WaitUntil(host.start + 3 * SECOND)
    );
    host.runner.retry_now();
    host.driver
        .on_event(Event::Resumed, host.start + 2 * SECOND);
    assert_eq!(host.settle(2 * SECOND, |_| true), Next::Idle);
    assert_eq!(host.sent.last().unwrap(), &("a".into(), 2 * SECOND));
    let a = host.attempts.iter().filter(|(k, _)| k == "a").count();
    assert_eq!(a, 3);
}

#[test]
fn a_retry_deadline_counts_from_its_settlement() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    host.runner = Runner::with_clock(Backoff::new(300 * MS, SECOND).unwrap(), {
        let time = host.clock.clone();
        std::sync::Arc::new(move || *time.lock().unwrap())
    });
    host.db
        .write(|tx| {
            NOTES.schedule(tx, "a".into(), "user")?;
            NOTES.schedule(tx, "b".into(), "user")
        })
        .unwrap();
    let mut run = host.runner.start();
    let batch = run.next_push().unwrap();
    let mut pending = NOTES.deliveries(&host.db, &Sink, batch);
    while let Some(delivery) = pending.next().unwrap() {
        if delivery.request().0 == "a" {
            // A slow first delivery: half a second passes before it settles.
            *host.clock.lock().unwrap() += 500 * MS;
            delivery.settle(true).unwrap();
        } else {
            delivery.settle(false).unwrap();
        }
    }
    drop(pending);
    assert_eq!(
        run.batch.next_retry(),
        Some(host.start + 800 * MS),
        "the deadline must follow the failure, not the start of the run"
    );
}

struct Stopper;
impl Push<String, String> for Stopper {
    type Error = Error;
    type Reply = Option<bool>;
    fn owner(&self) -> &str {
        "user"
    }
    fn prepare(&self, _: &Session<'_>, key: &String) -> Result<Option<String>, Error> {
        Ok(Some(key.clone()))
    }
    fn apply(
        &self,
        _: &Session<'_>,
        _: &String,
        _: &String,
        reply: Option<bool>,
        _: Revision,
    ) -> Result<Decision<Error>, Error> {
        Ok(match reply {
            Some(true) => Decision::Done,
            Some(false) => Decision::Retry,
            None => Decision::Stop(Error::Invalid("stop")),
        })
    }
}

fn recover_during_delivery(event: Event, failure: Failure) {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::new(&dir);
    let t = host.start;
    if event == Event::Authorized {
        // New credentials should not reset an unrelated delivery's backoff.
        host.write("b", Duration::ZERO);
        assert_eq!(
            host.settle(Duration::ZERO, |_| false),
            Next::WaitUntil(t + SECOND)
        );
    }
    host.write("a", Duration::ZERO);
    let job = push(&mut host.driver, t);
    let mut run = host.runner.start();
    let mut pending = NOTES.deliveries(&host.db, &Stopper, run.next_push().unwrap());
    let delivery = pending.next().unwrap().unwrap();
    assert_eq!(delivery.request().0, "a");
    // Recovery races with the reply from the old session.
    if event == Event::Resumed {
        host.runner.retry_now();
    }
    host.driver.on_event(event, t);
    assert!(delivery.settle(None).is_err());
    let report = Report::from_batch(&run.batch).failed(StepFailure::Push(failure));
    drop(run);
    host.driver.on_event(Event::Completed(job, report), t);

    // Starting a job is insufficient if its scan skips the affected delivery.
    let next = host.settle(Duration::ZERO, |_| true);
    assert_eq!(host.sent, [("a".into(), Duration::ZERO)]);
    if event == Event::Authorized {
        assert_eq!(next, Next::WaitUntil(t + SECOND));
    } else {
        assert_eq!(next, Next::Idle);
    }
}

#[test]
fn a_late_outage_does_not_delay_the_delivery_after_reconnection() {
    recover_during_delivery(Event::Resumed, Failure::Outage);
}

#[test]
fn a_late_refusal_does_not_delay_the_delivery_with_new_credentials() {
    recover_during_delivery(Event::Authorized, Failure::Unauthorized);
}

#[test]
fn a_stop_after_the_deadline_follows_the_job_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::new(&dir);
    let mut driver = Driver::default();
    let (t, clock) = (host.start, host.clock.clone());
    // Run one push. Each delivery's reply comes from `reply`, after
    // `took` has passed on the clock.
    let job =
        |driver: &mut Driver, at: Duration, reply: &dyn Fn(&str) -> (Option<bool>, Duration)| {
            *clock.lock().unwrap() = t + at;
            let Next::Push(job) = driver.poll(t + at) else {
                panic!("no push at {at:?}");
            };
            let mut run = host.runner.start();
            let mut stopped = false;
            'run: while let Some(batch) = run.next_push() {
                let mut pending = NOTES.deliveries(&host.db, &Stopper, batch);
                while let Some(delivery) = pending.next().unwrap() {
                    let (answer, took) = reply(&delivery.request().0.clone());
                    *clock.lock().unwrap() += took;
                    if delivery.settle(answer).is_err() {
                        stopped = true;
                        break 'run;
                    }
                }
            }
            let mut report = Report::from_batch(&run.batch);
            if stopped {
                report = report.failed(StepFailure::Push(Failure::Transient));
            }
            let end = *clock.lock().unwrap();
            driver.on_event(Event::Completed(job, report), end);
            end
        };
    host.db
        .write(|tx| NOTES.schedule(tx, "a".into(), "user"))
        .unwrap();
    driver.on_event(Event::Scheduled, t);
    job(&mut driver, Duration::ZERO, &|_| {
        (Some(false), Duration::ZERO)
    });
    // "a" is due at 1 s. "b" starts at 0.5 s and takes a second, so the
    // same run reaches "a" again at 1.5 s, where it stops the job.
    host.db
        .write(|tx| NOTES.schedule(tx, "b".into(), "user"))
        .unwrap();
    driver.on_event(Event::Scheduled, t + SECOND / 2);
    let end = job(&mut driver, SECOND / 2, &|key| match key {
        "b" => (Some(true), SECOND),
        _ => (None, Duration::ZERO),
    });
    assert_eq!(end, t + 3 * SECOND / 2);
    // The run reached "a" at 1.5 s, which used up its alarm. The host
    // classified the stop as transient, so the failed job waits 1 s
    // instead of rerunning for the deadline that already passed.
    assert_eq!(driver.poll(end), Next::WaitUntil(end + SECOND));
    // A stop leaves the backoff to that classification: the retry of the
    // job sends "a" again.
    let end = job(&mut driver, Duration::from_millis(2500), &|_| {
        (Some(true), Duration::ZERO)
    });
    assert_eq!(driver.poll(end), Next::Idle);
}

/// xorshift64*, so every seed replays exactly.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

struct Item {
    /// The server accepts the request from this time on.
    accepted_from: Duration,
    /// Always answered with an unknown outcome.
    poison: bool,
    failures: u32,
    /// Attempts wait until then.
    due: Duration,
    /// Starts one job, like the runner's alarm.
    alarm: Option<Duration>,
}

const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// A remote API and a `Runner`, reduced to what the driver can observe.
struct World {
    rng: Rng,
    pending: Vec<Item>,
    delivered: usize,
    network_from: Duration,
    pull_from: Duration,
    /// Scans per job, as with `Run::limit_scans`. None is unlimited.
    scan_limit: Option<u32>,
    poison_attempts: Vec<Duration>,
}

impl World {
    fn delay(failures: u32) -> Duration {
        (SECOND * (1 << failures.saturating_sub(1).min(20))).min(MAX_BACKOFF)
    }

    /// Like the runner's alarms: every one not yet taken, visited or not.
    fn next_retry(&self) -> Option<Instant> {
        let due = self.pending.iter().filter_map(|i| i.alarm);
        due.min().map(|d| START.with(|s| *s) + d)
    }

    fn run(&mut self, at: Duration, sync: bool) -> Report {
        // Items scheduled while the job runs arrive after it, so this job
        // never sees them. One scan visits every due item it holds, then a
        // second scan looks for more if the first reserved anything.
        let (mut progressed, mut reserved, mut stopped) = (false, false, false);
        let mut delivered = 0;
        // The pass takes every alarm that is due when it starts.
        for item in &mut self.pending {
            if item.alarm.is_some_and(|alarm| alarm <= at) {
                item.alarm = None;
            }
        }
        for item in &mut self.pending {
            if item.due > at {
                continue;
            }
            reserved = true;
            let offline = at < self.network_from;
            // Offline, a stop hands the schedule to the job's backoff and
            // to new work. Online, only the delivery's own backoff counts.
            if item.poison && !offline {
                self.poison_attempts.push(at);
            }
            if offline && self.rng.below(10) == 0 {
                // Decision::Stop leaves the delivery's backoff alone. The
                // job fails and leaves later items unscanned.
                stopped = true;
                break;
            }
            if item.poison || at < item.accepted_from || offline {
                item.failures += 1;
                item.due = at + Self::delay(item.failures);
                item.alarm = Some(item.due);
            } else {
                item.failures = u32::MAX;
                progressed = true;
                delivered += 1;
            }
        }
        self.pending.retain(|item| item.failures != u32::MAX);
        self.delivered += delivered;
        let mut report = Report {
            push: PushReport {
                progressed,
                exhausted: reserved && self.scan_limit == Some(1),
            },
            pulled: false,
            next_retry: self.next_retry(),
            failure: None,
        };
        if stopped {
            return report.failed(StepFailure::Push(Failure::Transient));
        }
        if sync {
            if at >= self.pull_from && at >= self.network_from {
                report = report.pulled();
            } else {
                return report.failed(StepFailure::Pull(Failure::Transient));
            }
        }
        report
    }

    fn retry_now(&mut self) {
        for item in &mut self.pending {
            item.failures = 0;
            item.due = Duration::ZERO;
            item.alarm = None;
        }
    }
}

thread_local! {
    static START: Instant = Instant::now();
}

const HORIZON: Duration = Duration::from_secs(3 * 3600);
/// Each job takes this long, so events also arrive while one is running.
const JOB: Duration = Duration::from_millis(1500);

struct Simulation {
    seed: u64,
    start: Instant,
    now: Duration,
    driver: Driver,
    world: World,
    rng: Rng,
    /// Sorted latest first.
    events: Vec<(Duration, Event)>,
    written: usize,
    /// New work arrived and no job has started since.
    fresh: bool,
    /// A refresh that no successful sync has served yet.
    refresh: Option<Duration>,
    /// Completed reports of earlier jobs, replayed late as duplicates.
    stale: Vec<(Job, Report)>,
    runs: Vec<Duration>,
    last_delivery: Duration,
    accepted: Duration,
}

impl Simulation {
    fn new(seed: u64) -> Self {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut events: Vec<_> = (0..rng.below(40) + 1)
            .map(|_| {
                let at = Duration::from_millis(rng.below(3_600_000));
                let event = match rng.below(10) {
                    0 => Event::Wake,
                    1 => Event::Resumed,
                    2 => Event::Refresh,
                    _ => Event::Scheduled,
                };
                (at, event)
            })
            .collect();
        events.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        let mut world = World {
            rng: Rng(rng.next() | 1),
            pending: Vec::new(),
            delivered: 0,
            network_from: Duration::from_secs(rng.below(3600)),
            pull_from: Duration::from_secs(rng.below(3600)),
            scan_limit: [None, Some(1)][rng.below(2) as usize],
            poison_attempts: Vec::new(),
        };
        if rng.below(2) == 0 {
            world.pending.push(Item {
                accepted_from: Duration::ZERO,
                poison: true,
                failures: 0,
                due: Duration::ZERO,
                alarm: None,
            });
            events.push((Duration::ZERO, Event::Scheduled));
        }
        Self {
            seed,
            start: START.with(|s| *s),
            now: Duration::ZERO,
            driver: Driver::default(),
            world,
            rng,
            events,
            written: 0,
            fresh: false,
            refresh: None,
            stale: Vec::new(),
            runs: Vec::new(),
            last_delivery: Duration::ZERO,
            accepted: Duration::ZERO,
        }
    }

    fn deliver_due(&mut self) {
        while self.events.last().is_some_and(|(at, _)| *at <= self.now) {
            let (_, event) = self.events.pop().unwrap();
            match event {
                Event::Scheduled => {
                    self.written += 1;
                    let accepted_from = self.now + Duration::from_secs(self.rng.below(600));
                    self.accepted = self.accepted.max(accepted_from);
                    self.world.pending.push(Item {
                        accepted_from,
                        poison: false,
                        failures: 0,
                        due: Duration::ZERO,
                        alarm: None,
                    });
                }
                Event::Resumed => self.world.retry_now(),
                Event::Refresh => self.refresh = self.refresh.or(Some(self.now)),
                _ => {}
            }
            self.fresh |= matches!(event, Event::Scheduled | Event::Wake | Event::Refresh);
            self.driver.on_event(event, self.start + self.now);
            // A late duplicate of an earlier report must change nothing.
            if !self.stale.is_empty() && self.rng.below(3) == 0 {
                let (job, report) = self.stale[self.rng.below(self.stale.len() as u64) as usize];
                self.driver
                    .on_event(Event::Completed(job, report), self.start + self.now);
            }
        }
    }

    /// False once the driver is idle with no events left, or at the horizon.
    fn step(&mut self) -> bool {
        self.deliver_due();
        let (seed, now) = (self.seed, self.now);
        let next = self.driver.poll(self.start + now);
        let (job, sync) = match next {
            Next::Push(job) => (job, false),
            Next::Sync(job) => (job, true),
            Next::WaitUntil(at) => {
                assert!(!self.fresh, "seed {seed}: new work waited at {now:?}");
                let at = at - self.start;
                assert!(at > now, "seed {seed}: no progress at {now:?}");
                self.now = self.events.last().map_or(at, |(next, _)| at.min(*next));
                return self.now < HORIZON;
            }
            Next::Idle => {
                assert!(!self.fresh, "seed {seed}: new work was dropped at {now:?}");
                match self.events.last() {
                    Some((next, _)) => self.now = *next,
                    None => return false,
                }
                return self.now < HORIZON;
            }
        };
        self.fresh = false;
        let delivered = self.world.delivered;
        let report = self.world.run(now, sync);
        if self.world.delivered > delivered {
            self.last_delivery = now;
        }
        if report.pulled {
            self.refresh = None;
        }
        self.runs.push(now);
        self.now += JOB;
        // Events during the job race with its completion.
        self.deliver_due();
        self.driver
            .on_event(Event::Completed(job, report), self.start + self.now);
        self.stale.push((job, report));
        self.now < HORIZON
    }
}

#[test]
fn simulated_failures_and_races_still_deliver_everything() {
    let mut runs = 0;
    for seed in 0..500 {
        let mut sim = Simulation::new(seed);
        let last_event = sim.events.first().map_or(Duration::ZERO, |(at, _)| *at);
        let resumes = sim
            .events
            .iter()
            .filter(|(_, e)| *e == Event::Resumed)
            .count() as u64;
        let mut steps = 0;
        while sim.step() {
            steps += 1;
            assert!(steps < 100_000, "seed {seed}: the executor spun");
        }
        runs += sim.runs.len();
        let accepted = sim.accepted.max(sim.world.network_from).max(last_event);
        let World {
            pending,
            delivered,
            poison_attempts,
            ..
        } = &sim.world;
        // A failing delivery never blocks the others.
        assert!(pending.iter().all(|i| i.poison), "seed {seed}");
        assert_eq!(*delivered, sim.written, "seed {seed}");
        // Once the network and server recover, delivery follows within
        // one maximum backoff.
        assert!(
            sim.last_delivery <= accepted + MAX_BACKOFF + 2 * JOB,
            "seed {seed}: delivered at {:?}, possible from {accepted:?}",
            sim.last_delivery
        );
        // A refresh is eventually served by a successful pull.
        assert!(sim.refresh.is_none(), "seed {seed}: refresh never pulled");
        // The failing delivery is retried on its own schedule, however
        // many writes arrive: a few quick retries after each reset, then
        // one per maximum backoff.
        let bound = (resumes + 1) * 10 + HORIZON.as_secs() / MAX_BACKOFF.as_secs();
        assert!(
            poison_attempts.len() as u64 <= bound,
            "seed {seed}: {} attempts of the failing delivery",
            poison_attempts.len()
        );
        if pending.is_empty() {
            assert!(!sim.driver.is_syncing(), "seed {seed}");
        }
    }
    // The simulation exercises the driver rather than passing vacuously.
    assert!(runs > 5_000, "{runs} runs");
}
