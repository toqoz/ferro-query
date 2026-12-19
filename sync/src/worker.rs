//! The standard way to run sync: one thread per account that owns the
//! [`Runner`] and the [`Driver`]. The application writes only the push and
//! pull steps. Applications with their own async runtime can drive
//! [`Driver`] and [`Runner`] directly instead.
use crate::{
    Backoff, Batch, Clock, Driver, Event, Failure, JobKind, Next, Report, Runner, Step,
    StepFailure, SystemClock,
};
use std::{
    num::NonZeroU32,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, mpsc},
    thread::JoinHandle,
};

/// Whether the app imported a remote range, including an empty one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullOutcome {
    Committed,
    /// Skip this import until the next refresh, for example when a newer
    /// app version is needed to read a pending delivery.
    Deferred,
}

/// The application side of one account's sync. All calls are serial on
/// the worker thread, outside the engine lock. The same handler can carry
/// application data (such as download counts) from start to finish.
pub trait Handler {
    /// Once per actual job, before any steps. Coalesced requests share it.
    fn started(&mut self, _kind: JobKind) {}

    /// Drain the outboxes. A job can have multiple push passes.
    fn push(&mut self, batch: &mut Batch) -> Result<(), Failure>;

    /// Import remote changes, or defer the import based on the preceding pushes.
    fn pull(&mut self, batch: &Batch) -> Result<PullOutcome, Failure>;

    /// Once per started job, after the driver has processed its result.
    /// Includes failures, interruptions, and all deliveries so far.
    fn finished(&mut self, _report: Report, _batch: &Batch) {}
}

/// Settings for an [`Engine`].
#[derive(Clone)]
pub struct Options {
    /// Spacing of retries, for failed deliveries and for failed jobs.
    pub backoff: Backoff,
    /// Scans per queue in one job. A job that runs out continues at once
    /// while it makes progress. `None` scans without a limit. Zero is not
    /// allowed: no delivery could ever proceed.
    pub scan_limit: Option<NonZeroU32>,
    /// Hold the first recovery job until [`Worker::resume`]. Useful when
    /// credentials are installed after opening the store.
    pub start_paused: bool,
    /// The time source for every deadline.
    pub clock: Arc<dyn Clock>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backoff: Backoff::default(),
            scan_limit: NonZeroU32::new(8),
            start_paused: false,
            clock: Arc::new(SystemClock),
        }
    }
}

struct State {
    driver: Driver,
    paused: bool,
    stopped: bool,
    // A manual refresh waits for the next sync, never for an already
    // running one. Releasing the senders wakes all callers together.
    waiters: Vec<mpsc::Sender<()>>,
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
                    paused: options.start_paused,
                    stopped: false,
                    waiters: Vec::new(),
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

    /// Start the account's thread. A panic in a step or in
    /// `started` counts as a transient failure. A panic in `finished`
    /// cannot change an already recorded result.
    pub fn spawn(self, mut handler: impl Handler + Send + 'static) -> std::io::Result<Worker> {
        let shared = self.shared;
        let inner = shared.clone();
        let thread = std::thread::Builder::new()
            .name("whit-sync".into())
            .spawn(move || work(&inner, &mut handler))?;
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

    /// Request a refresh and wait off the UI thread until its first
    /// attempt has published its result. Requests before that job starts
    /// share the same completion. A request during a job targets the next.
    ///
    /// If paused, stopped, blocked by credentials or an outage, or called
    /// on the worker itself, record the request without waiting for recovery.
    /// Observe the actual outcome through [`Handler::finished`].
    pub fn refresh_and_wait(&self) {
        let (tx, rx) = mpsc::channel();
        let mut state = self.shared.lock();
        state
            .driver
            .on_event(Event::Refresh, self.shared.options.clock.now());
        if state.paused
            || state.stopped
            || state.driver.is_unauthorized()
            || self
                .thread
                .as_ref()
                .is_some_and(|t| t.thread().id() == std::thread::current().id())
        {
            return;
        }
        state.waiters.push(tx);
        drop(state);
        self.shared.changed.notify_one();
        let _ = rx.recv();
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
        let mut state = self.shared.lock();
        state.paused = true;
        state.waiters.clear();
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
        let mut state = self.shared.lock();
        state.stopped = true;
        state.waiters.clear();
        drop(state);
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

fn run_job(shared: &Shared, kind: JobKind, handler: &mut impl Handler) -> (Report, Batch) {
    let mut run = shared.runner.start();
    // Only the worker starts its private runner.
    debug_assert!(run.owns());
    if let Some(limit) = shared.options.scan_limit {
        run.limit_scans(limit.get());
    }
    let mut pulled = false;
    let mut failure = None;
    loop {
        let next = match kind {
            JobKind::Sync => run.next_step(),
            JobKind::Push => run.next_push().map(Step::Push),
        };
        let Some(next) = next else { break };
        let phase = match next {
            Step::Push(_) => StepFailure::Push,
            Step::Pull(_) => StepFailure::Pull,
        };
        if shared.lock().stopped {
            failure = Some(phase(Failure::Interrupted));
            break;
        }
        // Catch at the step so a panic cannot lose prior delivery counts.
        let result = catch_unwind(AssertUnwindSafe(|| match next {
            Step::Push(batch) => handler.push(batch),
            Step::Pull(batch) => {
                pulled = handler.pull(batch)? == PullOutcome::Committed;
                Ok(())
            }
        }))
        .unwrap_or(Err(Failure::Transient));
        if let Err(f) = result {
            failure = Some(phase(f));
            break;
        }
    }
    let report = Report {
        pulled,
        failure,
        ..Report::from_batch(&run.batch)
    };
    #[cfg(feature = "tracing")]
    if failure.is_some() {
        run.close_trace("failed");
    }
    (report, std::mem::take(&mut run.batch))
}

fn work(shared: &Shared, handler: &mut impl Handler) {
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
        let (job, kind) = match state.driver.poll(now) {
            Next::Push(job) => (job, JobKind::Push),
            Next::Sync(job) => (job, JobKind::Sync),
            Next::WaitUntil(at) => {
                state.waiters.clear();
                let timeout = at.saturating_duration_since(now);
                state = shared
                    .changed
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                continue;
            }
            Next::Idle => {
                state.waiters.clear();
                state = shared.wait(state);
                continue;
            }
        };
        let waiters = std::mem::take(&mut state.waiters);
        debug_assert!(waiters.is_empty() || kind == JobKind::Sync);
        drop(state);
        let (report, batch) = catch_unwind(AssertUnwindSafe(|| {
            handler.started(kind);
            run_job(shared, kind, handler)
        }))
        .unwrap_or_else(|_| {
            (
                Report::default().failed(StepFailure::Push(Failure::Transient)),
                Batch::default(),
            )
        });
        shared
            .lock()
            .driver
            .on_event(Event::Completed(job, report), shared.options.clock.now());
        let _ = catch_unwind(AssertUnwindSafe(|| handler.finished(report, &batch)));
        drop(waiters);
        state = shared.lock();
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
    fn holding_back_an_unsupported_pull_does_not_report_an_import() {
        let engine = Engine::default();
        struct Unsupported;
        impl Handler for Unsupported {
            fn push(&mut self, batch: &mut Batch) -> Result<(), Failure> {
                batch.unsupported = 1;
                Ok(())
            }
            fn pull(&mut self, batch: &Batch) -> Result<PullOutcome, Failure> {
                assert!(batch.unsupported > 0);
                Ok(PullOutcome::Deferred)
            }
        }
        let (report, _) = run_job(&engine.shared, JobKind::Sync, &mut Unsupported);
        assert_eq!(report.failure, None);
        assert!(!report.pulled);
    }

    #[test]
    fn a_panicking_pull_keeps_the_push_report() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("test.db"), Config::default(), &[SCHEMA]).unwrap();
        db.write(|tx| NOTES.schedule(tx, "a".into(), "user"))
            .unwrap();
        let engine = Engine::default();
        struct Importer(Database);
        impl Handler for Importer {
            fn push(&mut self, batch: &mut Batch) -> Result<(), Failure> {
                let mut pending = NOTES.deliveries(&self.0, &Sink, batch);
                while let Some(delivery) = pending.next().unwrap() {
                    delivery.settle(()).unwrap();
                }
                Ok(())
            }
            fn pull(&mut self, _: &Batch) -> Result<PullOutcome, Failure> {
                panic!("importer bug")
            }
        }
        let (report, _) = run_job(&engine.shared, JobKind::Sync, &mut Importer(db));
        assert!(report.push.progressed);
        assert!(!report.pulled);
        assert_eq!(report.failure, Some(StepFailure::Pull(Failure::Transient)));
    }
    struct WaitTest {
        began: mpsc::Sender<JobKind>,
        release: mpsc::Receiver<()>,
        result: Result<(), Failure>,
    }
    impl Handler for WaitTest {
        fn started(&mut self, kind: JobKind) {
            self.began.send(kind).unwrap();
        }
        fn push(&mut self, _: &mut Batch) -> Result<(), Failure> {
            self.result
        }
        fn pull(&mut self, _: &Batch) -> Result<PullOutcome, Failure> {
            Ok(PullOutcome::Committed)
        }
        fn finished(&mut self, _: Report, _: &Batch) {
            self.release.recv_timeout(LONG).unwrap();
        }
    }

    const LONG: std::time::Duration = std::time::Duration::from_secs(10);

    #[test]
    fn initial_recovery_cannot_get_a_head_start_on_login() {
        let engine = Engine::new(Options {
            start_paused: true,
            ..Options::default()
        });
        // A worker can already have claimed this push by the time spawn
        // returns. Calling pause on that worker cannot take the job back.
        assert!(engine.shared.lock().paused);
        let (began, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let worker = engine
            .spawn(WaitTest {
                began,
                release: gate,
                result: Ok(()),
            })
            .unwrap();
        worker.refresh();
        worker.resume();
        assert_eq!(started.recv_timeout(LONG).unwrap(), JobKind::Sync);
        release.send(()).unwrap();
        worker.stop();
    }

    #[test]
    fn waiters_during_a_sync_share_the_next_completion() {
        let (began, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let engine = Engine::default();
        engine.handle().refresh();
        let worker = Arc::new(
            engine
                .spawn(WaitTest {
                    began,
                    release: gate,
                    result: Ok(()),
                })
                .unwrap(),
        );
        assert_eq!(started.recv_timeout(LONG).unwrap(), JobKind::Sync);
        let (done, returned) = mpsc::channel();
        for _ in 0..2 {
            let (worker, done) = (worker.clone(), done.clone());
            std::thread::spawn(move || {
                worker.refresh_and_wait();
                done.send(()).unwrap();
            });
        }
        let deadline = std::time::Instant::now() + LONG;
        while worker.shared.lock().waiters.len() < 2 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        release.send(()).unwrap();
        assert_eq!(started.recv_timeout(LONG).unwrap(), JobKind::Sync);
        assert!(returned.try_recv().is_err());
        release.send(()).unwrap();
        returned.recv_timeout(LONG).unwrap();
        returned.recv_timeout(LONG).unwrap();
    }

    #[test]
    fn a_blocked_refresh_does_not_wait_for_recovery() {
        for failure in [Failure::Unauthorized, Failure::Outage] {
            let (began, started) = mpsc::channel();
            let (release, gate) = mpsc::channel();
            let now = std::time::Instant::now();
            let engine = Engine::new(Options {
                clock: Arc::new(move || now),
                ..Options::default()
            });
            let worker = engine
                .spawn(WaitTest {
                    began,
                    release: gate,
                    result: Err(failure),
                })
                .unwrap();
            started.recv_timeout(LONG).unwrap();
            release.send(()).unwrap();
            let (done, returned) = mpsc::channel();
            std::thread::spawn(move || {
                worker.refresh_and_wait();
                worker.pause();
                worker.refresh_and_wait();
                done.send(()).unwrap();
            });
            returned.recv_timeout(LONG).unwrap();
        }
    }
}
