//! The standard way to run sync: one thread per account that owns the
//! [`Runner`] and the [`Driver`]. The application writes only the push and
//! pull steps. Applications with their own async runtime can drive
//! [`Driver`] and [`Runner`] directly instead.
use crate::{
    Backoff, Clock, Driver, Event, Failure, Next, Report, Runner, Step, StepFailure, SystemClock,
};
use std::{
    num::NonZeroU32,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
};

/// Settings for an [`Engine`].
#[derive(Clone)]
pub struct Options {
    /// Spacing of retries, for failed deliveries and for failed jobs.
    pub backoff: Backoff,
    /// Scans per queue in one job. A job that runs out continues at once
    /// while it makes progress. `None` scans without a limit. Zero is not
    /// allowed: no delivery could ever proceed.
    pub scan_limit: Option<NonZeroU32>,
    /// The time source for every deadline.
    pub clock: Arc<dyn Clock>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backoff: Backoff::default(),
            scan_limit: NonZeroU32::new(8),
            clock: Arc::new(SystemClock),
        }
    }
}

struct State {
    driver: Driver,
    paused: bool,
    stopped: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    runner: Runner,
    options: Options,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, event: Event) {
        let mut state = self.lock();
        state.driver.on_event(event, self.options.clock.now());
        drop(state);
        self.changed.notify_one();
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(state).unwrap_or_else(|e| e.into_inner())
    }
}

/// An account's sync before its thread starts. Create it before the
/// database, so commit signals reach it from the first write.
///
/// ```
/// # use whit_sqlite::{Config, Database};
/// # use whit_sync::{Engine, OutboxScheduled, SCHEMA};
/// # fn main() -> whit_sqlite::Result<()> {
/// # let dir = tempfile::tempdir().unwrap();
/// let engine = Engine::default();
/// let db = Database::open(dir.path().join("app.db"), Config::default(), &[SCHEMA])?
///     .on_signal::<OutboxScheduled>(engine.waker());
/// # Ok(())
/// # }
/// ```
pub struct Engine {
    shared: Arc<Shared>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new(Options::default())
    }
}

impl Engine {
    /// The first job pushes, to recover work left by an earlier process.
    pub fn new(options: Options) -> Self {
        let mut driver = Driver::new(options.backoff);
        driver.on_event(Event::Resumed, options.clock.now());
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    driver,
                    paused: false,
                    stopped: false,
                }),
                changed: Condvar::new(),
                runner: Runner::with_clock(options.backoff, options.clock.clone()),
                options,
            }),
        }
    }

    /// Requests a push. Pass it to `Database::on_signal::<OutboxScheduled>`.
    /// It never waits for a running job.
    pub fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let handle = self.handle();
        move || handle.wake()
    }

    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    /// Start the account's thread. `step` runs every push and pull: drain
    /// the outboxes into `Step::Push` and import into `Step::Pull`. Return
    /// a [`Failure`] to end the job early. A panic counts as
    /// [`Failure::Transient`].
    pub fn spawn(
        self,
        mut step: impl FnMut(Step<'_>) -> Result<(), Failure> + Send + 'static,
    ) -> std::io::Result<Worker> {
        let shared = self.shared;
        let inner = shared.clone();
        let thread = std::thread::Builder::new()
            .name("whit-sync".into())
            .spawn(move || work(&inner, &mut step))?;
        Ok(Worker {
            shared,
            thread: Some(thread),
        })
    }
}

/// Requests work from any thread. Each call only records the request and
/// never waits for a running job.
#[derive(Clone)]
pub struct Handle(Arc<Shared>);

impl Handle {
    /// Push now. Commit signals do this. Call it also from cross-process
    /// notifications when another process writes the same database.
    pub fn wake(&self) {
        self.0.send(Event::Scheduled);
    }

    /// Push, pull once, then push anything scheduled meanwhile.
    pub fn refresh(&self) {
        self.0.send(Event::Refresh);
    }

    /// New credentials are in place: resume after an authorization failure.
    pub fn authorized(&self) {
        self.0.send(Event::Authorized);
    }
}

/// The running sync thread of one account.
///
/// Stopping, including by drop, waits for the running step to return and
/// runs no further step, even within the same job. Whit does not interrupt the transport: cancel it from
/// the application when stopping must be quick. An unsettled delivery stays
/// frozen and is replayed later, so stop before closing the database, for
/// example on sign-out. Dropping the worker on its own thread, inside a
/// step, stops it after that step without waiting.
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    pub fn wake(&self) {
        self.handle().wake();
    }

    pub fn refresh(&self) {
        self.handle().refresh();
    }

    pub fn authorized(&self) {
        self.handle().authorized();
    }

    /// A job is running. Memory-only, for the UI.
    pub fn is_syncing(&self) -> bool {
        self.shared.lock().driver.is_syncing()
    }

    /// Waiting for [`Self::authorized`].
    pub fn is_unauthorized(&self) -> bool {
        self.shared.lock().driver.is_unauthorized()
    }

    /// Start no new job, for example while the OS restricts background
    /// work. A running job finishes. Requests are still recorded.
    pub fn pause(&self) {
        self.shared.lock().paused = true;
    }

    /// Undo [`Self::pause`]. Also call it on foreground or reconnect: it
    /// pushes now and makes every failed delivery and job due.
    pub fn resume(&self) {
        self.shared.runner.retry_now();
        self.shared.lock().paused = false;
        self.shared.send(Event::Resumed);
    }

    /// Wait for a running job, then end the thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.lock().stopped = true;
        self.shared.changed.notify_one();
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != std::thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_job(
    shared: &Shared,
    sync: bool,
    step: &mut impl FnMut(Step<'_>) -> Result<(), Failure>,
) -> Report {
    let mut run = shared.runner.start();
    if !run.owns() {
        // Only this thread starts the private runner.
        return Report::default().failed(StepFailure::Push(Failure::Interrupted));
    }
    if let Some(limit) = shared.options.scan_limit {
        run.limit_scans(limit.get());
    }
    let (mut pulled, mut failure) = (false, None);
    loop {
        let next = if sync {
            run.next_step()
        } else {
            run.next_push().map(Step::Push)
        };
        let Some(next) = next else { break };
        let pull = matches!(next, Step::Pull(_));
        let phase = |f| {
            if pull {
                StepFailure::Pull(f)
            } else {
                StepFailure::Push(f)
            }
        };
        // A stopped worker runs no further step, not even within this job.
        if shared.lock().stopped {
            failure = Some(phase(Failure::Interrupted));
            break;
        }
        // Catch a panic at the step, so the batch so far still reports.
        let result =
            catch_unwind(AssertUnwindSafe(|| step(next))).unwrap_or(Err(Failure::Transient));
        match result {
            Ok(()) => pulled |= pull,
            Err(f) => {
                failure = Some(phase(f));
                break;
            }
        }
    }
    let mut report = Report::from_batch(&run.batch);
    if pulled {
        report = report.pulled();
    }
    match failure {
        Some(f) => report.failed(f),
        None => report,
    }
}

fn work(shared: &Shared, step: &mut impl FnMut(Step<'_>) -> Result<(), Failure>) {
    let mut state = shared.lock();
    loop {
        if state.stopped {
            return;
        }
        if state.paused {
            state = shared.wait(state);
            continue;
        }
        let now = shared.options.clock.now();
        let (job, sync) = match state.driver.poll(now) {
            Next::Push(job) => (job, false),
            Next::Sync(job) => (job, true),
            Next::WaitUntil(at) => {
                let timeout = at.saturating_duration_since(now);
                state = shared
                    .changed
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                continue;
            }
            Next::Idle => {
                state = shared.wait(state);
                continue;
            }
        };
        drop(state);
        let report = catch_unwind(AssertUnwindSafe(|| run_job(shared, sync, step)))
            .unwrap_or_else(|_| Report::default().failed(StepFailure::Push(Failure::Transient)));
        state = shared.lock();
        state
            .driver
            .on_event(Event::Completed(job, report), shared.options.clock.now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Decision, Outbox, Push, Revision, SCHEMA};
    use whit_sqlite::{Config, Database, Error, Session};

    const NOTES: Outbox<String, String> = Outbox::new("notes");
    struct Sink;
    impl Push<String, String> for Sink {
        type Error = Error;
        type Reply = ();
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
            _: (),
            _: Revision,
        ) -> Result<Decision<Error>, Error> {
            Ok(Decision::Done)
        }
    }

    #[test]
    fn a_panicking_pull_keeps_the_push_report() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("test.db"), Config::default(), &[SCHEMA]).unwrap();
        db.write(|tx| NOTES.schedule(tx, "a".into(), "user"))
            .unwrap();
        let engine = Engine::default();
        let report = run_job(&engine.shared, true, &mut |step| {
            match step {
                Step::Push(batch) => {
                    let mut pending = NOTES.deliveries(&db, &Sink, batch);
                    while let Some(delivery) = pending.next().unwrap() {
                        delivery.settle(()).unwrap();
                    }
                }
                Step::Pull(_) => panic!("importer bug"),
            }
            Ok(())
        });
        assert!(report.push.progressed);
        assert!(!report.pulled);
        assert_eq!(report.failure, Some(StepFailure::Pull(Failure::Transient)));
    }
}
