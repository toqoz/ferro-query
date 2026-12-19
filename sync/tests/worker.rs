//! Real threads with short backoffs. Every wait has a generous timeout,
//! so a regression fails instead of hanging.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Backoff, Decision, Event, Failure, Outbox, Push, Report, Revision, Runner, SCHEMA, Work, Worker,
};

const LONG: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(150);

fn backoff() -> Backoff {
    Backoff::new(Duration::from_millis(10), Duration::from_millis(40)).unwrap()
}

#[track_caller]
fn next(jobs: &Receiver<Work>) -> Work {
    jobs.recv_timeout(LONG).expect("no job started")
}

#[track_caller]
fn none(jobs: &Receiver<Work>) {
    assert_eq!(jobs.recv_timeout(QUIET), Err(RecvTimeoutError::Timeout));
}

#[test]
fn recovers_on_start_and_coalesces_events_during_a_job() {
    let (started, jobs) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let worker = Worker::spawn(Arc::default(), backoff(), move |work, _, _| {
        started.send(work).unwrap();
        gate.lock().unwrap().recv_timeout(LONG).unwrap();
        Report::default()
    })
    .unwrap();
    // A new worker pushes once to recover earlier work.
    assert_eq!(next(&jobs), Work::Push);
    assert!(worker.is_syncing());
    // Sending never waits for the running job.
    let handle = worker.handle();
    let sent = Instant::now();
    for _ in 0..5 {
        handle.send(Event::Scheduled);
    }
    assert!(sent.elapsed() < Duration::from_secs(1));
    release.send(()).unwrap();
    assert_eq!(next(&jobs), Work::Push);
    release.send(()).unwrap();
    none(&jobs);
    assert!(!worker.is_syncing());

    worker.send(Event::Refresh);
    assert_eq!(next(&jobs), Work::Sync);
    release.send(()).unwrap();
    none(&jobs);
}

#[test]
fn retries_after_failures_and_survives_a_panicking_job() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let (started, jobs) = mpsc::channel();
    let _worker = Worker::spawn(Arc::default(), backoff(), move |work, _, _| {
        started.send(work).unwrap();
        match count.fetch_add(1, Ordering::SeqCst) {
            0 => Report::default().failed(Failure::Transient),
            1 => panic!("transport bug"),
            _ => Report::default(),
        }
    })
    .unwrap();
    for _ in 0..3 {
        next(&jobs);
    }
    none(&jobs);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn pause_resume_and_authorization() {
    let (started, jobs) = mpsc::channel();
    let refuse = Arc::new(Mutex::new(true));
    let refusing = refuse.clone();
    let worker = Worker::spawn(Arc::default(), backoff(), move |work, _, _| {
        started.send(work).unwrap();
        if *refusing.lock().unwrap() {
            Report::default().failed(Failure::Unauthorized)
        } else {
            Report::default()
        }
    })
    .unwrap();
    next(&jobs);
    none(&jobs);
    assert!(worker.is_unauthorized());
    worker.send(Event::Scheduled);
    none(&jobs);
    *refuse.lock().unwrap() = false;
    worker.send(Event::Authorized);
    next(&jobs);
    none(&jobs);

    worker.pause();
    worker.send(Event::Scheduled);
    none(&jobs);
    worker.resume();
    next(&jobs);
    none(&jobs);
}

#[test]
fn stop_waits_for_the_running_job_and_starts_no_other() {
    let (started, jobs) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let finished = Arc::new(AtomicUsize::new(0));
    let done = finished.clone();
    let worker = Worker::spawn(Arc::default(), backoff(), move |work, _, _| {
        started.send(work).unwrap();
        gate.lock().unwrap().recv_timeout(LONG).unwrap();
        done.fetch_add(1, Ordering::SeqCst);
        Report::default()
    })
    .unwrap();
    next(&jobs);
    worker.send(Event::Scheduled);
    let stopper = std::thread::spawn(move || worker.stop());
    std::thread::sleep(QUIET);
    assert!(!stopper.is_finished());
    release.send(()).unwrap();
    stopper.join().unwrap();
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    // The thread ended and dropped the job closure without another start.
    assert_eq!(jobs.recv_timeout(LONG), Err(RecvTimeoutError::Disconnected));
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
fn commits_start_pushes_without_application_calls() {
    let dir = tempfile::tempdir().unwrap();
    let handle = Arc::new(Mutex::new(None::<whit_sync::Handle>));
    let notify = handle.clone();
    let db = Arc::new(
        Database::open(dir.path().join("test.db"), Config::default(), &[SCHEMA])
            .unwrap()
            // Stands in for on_signal::<OutboxScheduled> until both land.
            .on_commit(move |_| {
                if let Some(handle) = &*notify.lock().unwrap() {
                    handle.send(Event::Scheduled);
                }
            }),
    );
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (pushed, pushes) = mpsc::channel();
    let flaky = Arc::new(AtomicUsize::new(1));
    let (store, sink) = (db.clone(), Sink(sent.clone()));
    let worker = Worker::spawn(
        Arc::new(Runner::new(backoff())),
        backoff(),
        move |_, runner, now| {
            let mut run = runner.start(now);
            while let Some(batch) = run.next_push() {
                let mut pending = NOTES.deliveries(&*store, &sink, batch);
                while let Some(delivery) = pending.next().unwrap() {
                    // The first attempt fails once and is retried by deadline.
                    let accepted = flaky
                        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                        .is_err();
                    delivery.settle(accepted).unwrap();
                }
            }
            pushed.send(()).unwrap();
            Report::from_batch(&run.batch)
        },
    )
    .unwrap();
    *handle.lock().unwrap() = Some(worker.handle());
    pushes.recv_timeout(LONG).unwrap();
    for key in ["a", "b"] {
        db.write(|tx| NOTES.schedule(tx, key.into(), "user"))
            .unwrap();
    }
    let deadline = Instant::now() + LONG;
    while sent.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "not delivered");
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.stop();
    let left: i64 = db
        .read(|tx| tx.one("SELECT count(*) FROM sync_outbox", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(left, 0);
}
