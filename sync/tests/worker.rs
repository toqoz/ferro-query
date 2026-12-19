//! Real threads with short backoffs. Every wait has a generous timeout,
//! so a regression fails instead of hanging.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Backoff, Batch, Decision, Engine, Failure, Handler, Options, Outbox, OutboxScheduled,
    PullOutcome, Push, Revision, SCHEMA, Step, Worker,
};

// These tests only observe the individual steps.
fn handler(f: impl FnMut(Step<'_>) -> Result<(), Failure>) -> impl Handler {
    struct Steps<F>(F);
    impl<F: FnMut(Step<'_>) -> Result<(), Failure>> Handler for Steps<F> {
        fn push(&mut self, batch: &mut Batch) -> Result<(), Failure> {
            (self.0)(Step::Push(batch))
        }
        fn pull(&mut self, batch: &Batch) -> Result<PullOutcome, Failure> {
            (self.0)(Step::Pull(batch))?;
            Ok(PullOutcome::Committed)
        }
    }
    Steps(f)
}

const LONG: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(150);

fn options() -> Options {
    Options {
        backoff: Backoff::new(Duration::from_millis(10), Duration::from_millis(40)).unwrap(),
        ..Options::default()
    }
}

/// What the application saw: one entry per step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Push,
    Pull,
}

#[track_caller]
fn next(steps: &Receiver<Seen>) -> Seen {
    steps.recv_timeout(LONG).expect("no step ran")
}

#[track_caller]
fn none(steps: &Receiver<Seen>) {
    assert_eq!(steps.recv_timeout(QUIET), Err(RecvTimeoutError::Timeout));
}

fn record(seen: &Sender<Seen>, step: &Step<'_>) {
    seen.send(match step {
        Step::Push(_) => Seen::Push,
        Step::Pull(_) => Seen::Pull,
    })
    .unwrap();
}

#[test]
fn recovers_on_start_and_coalesces_requests_during_a_job() {
    let (seen, steps) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let worker = Engine::new(options())
        .spawn(handler(move |step| {
            record(&seen, &step);
            gate.lock().unwrap().recv_timeout(LONG).unwrap();
            Ok(())
        }))
        .unwrap();
    // A new worker pushes once to recover earlier work.
    assert_eq!(next(&steps), Seen::Push);
    assert!(worker.is_syncing());
    // Requests never wait for the running job.
    let handle = worker.handle();
    let sent = Instant::now();
    for _ in 0..5 {
        handle.wake();
    }
    assert!(sent.elapsed() < Duration::from_secs(1));
    release.send(()).unwrap();
    assert_eq!(next(&steps), Seen::Push);
    release.send(()).unwrap();
    none(&steps);
    assert!(!worker.is_syncing());
}

#[test]
fn refresh_always_pulls_after_pushing() {
    let (seen, steps) = mpsc::channel();
    let worker = Engine::new(options())
        .spawn(handler(move |step| {
            record(&seen, &step);
            Ok(())
        }))
        .unwrap();
    assert_eq!(next(&steps), Seen::Push);
    none(&steps);
    // The engine owns its runner, so nothing else can hold it while a
    // refresh runs and turn the sync into an empty pass.
    worker.refresh();
    assert_eq!(next(&steps), Seen::Push);
    assert_eq!(next(&steps), Seen::Pull);
    none(&steps);
}

#[test]
fn retries_failed_jobs_and_survives_a_panicking_step() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let (seen, steps) = mpsc::channel();
    let _worker = Engine::new(options())
        .spawn(handler(move |step| {
            record(&seen, &step);
            match count.fetch_add(1, Ordering::SeqCst) {
                0 => Err(Failure::Transient),
                1 => panic!("transport bug"),
                _ => Ok(()),
            }
        }))
        .unwrap();
    for _ in 0..3 {
        next(&steps);
    }
    none(&steps);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn pause_resume_and_authorization() {
    let (seen, steps) = mpsc::channel();
    let refuse = Arc::new(AtomicBool::new(true));
    let refusing = refuse.clone();
    let worker = Engine::new(options())
        .spawn(handler(move |step| {
            record(&seen, &step);
            if refusing.load(Ordering::SeqCst) {
                Err(Failure::Unauthorized)
            } else {
                Ok(())
            }
        }))
        .unwrap();
    next(&steps);
    none(&steps);
    assert!(worker.is_unauthorized());
    worker.wake();
    none(&steps);
    refuse.store(false, Ordering::SeqCst);
    worker.authorized();
    next(&steps);
    none(&steps);

    worker.pause();
    worker.wake();
    none(&steps);
    worker.resume();
    next(&steps);
    none(&steps);
}

#[test]
fn stop_waits_for_the_running_job_and_starts_no_other() {
    let (seen, steps) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let finished = Arc::new(AtomicUsize::new(0));
    let done = finished.clone();
    let worker = Engine::new(options())
        .spawn(handler(move |step| {
            record(&seen, &step);
            gate.lock().unwrap().recv_timeout(LONG).unwrap();
            done.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }))
        .unwrap();
    next(&steps);
    worker.wake();
    let stopper = std::thread::spawn(move || worker.stop());
    std::thread::sleep(QUIET);
    assert!(!stopper.is_finished());
    release.send(()).unwrap();
    stopper.join().unwrap();
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    // The thread ended and dropped the step closure without another start.
    assert_eq!(
        steps.recv_timeout(LONG),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn dropping_the_worker_inside_a_step_does_not_panic() {
    // For example the last strong reference to an account that owns the
    // worker, released by the sync thread itself.
    let slot: Arc<Mutex<Option<Worker>>> = Arc::default();
    let owner = slot.clone();
    let (dropped, outcome) = mpsc::channel();
    let worker = Engine::new(options())
        .spawn(handler(move |_| {
            std::thread::sleep(Duration::from_millis(20));
            let worker = owner.lock().unwrap().take();
            let clean = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(worker)));
            let _ = dropped.send(clean.is_ok());
            Ok(())
        }))
        .unwrap();
    *slot.lock().unwrap() = Some(worker);
    assert_eq!(outcome.recv_timeout(LONG), Ok(true));
    // The thread ends after the step, without another job.
    assert_eq!(
        outcome.recv_timeout(LONG),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn no_step_runs_after_the_worker_is_dropped() {
    // Sign-out releases the last reference to the account while a
    // refresh is pushing. The pull must not run afterwards.
    let slot: Arc<Mutex<Option<Worker>>> = Arc::default();
    let owner = slot.clone();
    let (seen, steps) = mpsc::channel();
    let engine = Engine::new(options());
    let handle = engine.handle();
    let (ready, started) = mpsc::channel();
    let worker = engine
        .spawn(handler(move |step| {
            record(&seen, &step);
            if matches!(step, Step::Push(_)) {
                let _ = ready.send(());
                drop(owner.lock().unwrap().take());
            }
            Ok(())
        }))
        .unwrap();
    // The recovery push finds no worker in the slot yet.
    started.recv_timeout(LONG).unwrap();
    assert_eq!(next(&steps), Seen::Push);
    std::thread::sleep(QUIET);
    *slot.lock().unwrap() = Some(worker);
    handle.refresh();
    assert_eq!(next(&steps), Seen::Push);
    assert_eq!(
        steps.recv_timeout(LONG),
        Err(RecvTimeoutError::Disconnected)
    );
}

struct Sink(Arc<Mutex<Vec<String>>>);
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
        key: &String,
        _: &String,
        accepted: bool,
        _: Revision,
    ) -> Result<Decision<Error>, Error> {
        if !accepted {
            return Ok(Decision::Retry);
        }
        self.0.lock().unwrap().push(key.clone());
        Ok(Decision::Done)
    }
}

const NOTES: Outbox<String, String> = Outbox::new("notes");

#[test]
fn commits_start_pushes_from_the_first_write() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(options());
    let db = Arc::new(
        Database::open(dir.path().join("test.db"), Config::default(), &[SCHEMA])
            .unwrap()
            .on_signal::<OutboxScheduled>(engine.waker()),
    );
    // Committed before the thread exists: the engine already listens.
    db.write(|tx| NOTES.schedule(tx, "early".into(), "user"))
        .unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (pushed, pushes) = mpsc::channel();
    let flaky = Arc::new(AtomicBool::new(true));
    let (store, sink) = (db.clone(), Sink(sent.clone()));
    let worker = engine
        .spawn(handler(move |step| {
            let Step::Push(batch) = step else {
                return Ok(());
            };
            let mut pending = NOTES.deliveries(&*store, &sink, batch);
            while let Some(delivery) = pending.next().map_err(|_| Failure::Transient)? {
                // The first attempt fails and is retried at its deadline.
                let accepted = !flaky.swap(false, Ordering::SeqCst);
                delivery.settle(accepted).map_err(|_| Failure::Transient)?;
            }
            let _ = pushed.send(());
            Ok(())
        }))
        .unwrap();
    pushes.recv_timeout(LONG).unwrap();
    // Written after the first scan: the commit signal wakes the worker.
    db.write(|tx| NOTES.schedule(tx, "late".into(), "user"))
        .unwrap();
    let deadline = Instant::now() + LONG;
    while sent.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "not delivered");
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.stop();
    let mut sent = sent.lock().unwrap().clone();
    sent.sort();
    assert_eq!(sent, ["early", "late"]);
    let left: i64 = db
        .read(|tx| tx.one("SELECT count(*) FROM sync_outbox", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(left, 0);
}
