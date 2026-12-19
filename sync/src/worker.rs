//! A standard executor for [`Driver`]: one thread per account, woken by
//! events or by the next deadline. Applications that use their own async
//! runtime can drive [`Driver`] directly instead.
use crate::{Backoff, Driver, Event, Failure, Next, Report, Runner};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
    time::Instant,
};

/// The job the application runs for the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// Drain the outboxes with [`Run::next_push`](crate::Run::next_push).
    Push,
    /// Push, pull and drain with [`Run::next_step`](crate::Run::next_step).
    Sync,
}

struct State {
    driver: Driver,
    paused: bool,
    stopped: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    runner: Arc<Runner>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, event: Event) {
        // Completions come only from the worker's own jobs.
        if matches!(event, Event::Completed(..)) {
            return;
        }
        if event == Event::Resumed {
            self.runner.retry_now();
        }
        let mut state = self.lock();
        state.driver.on_event(event, Instant::now());
        drop(state);
        self.changed.notify_one();
    }
}

/// Sends events to a [`Worker`] from any thread, including a
/// [`Database::on_signal`](whit_sqlite::Database::on_signal) handler. Sending
/// never waits for a job: the worker holds no lock while a job runs.
#[derive(Clone)]
pub struct Handle(Arc<Shared>);

impl Handle {
    /// Pass `Scheduled`, `Wake`, `Resumed`, `Refresh` or `Authorized`.
    /// `Resumed` also makes failed deliveries due. `Completed` is ignored.
    pub fn send(&self, event: Event) {
        self.0.send(event);
    }
}

/// Owns the sync thread of one account. The application supplies only the
/// job: its transport, error classification and conflict rules.
///
/// Stopping, including by drop, waits for a running job to return and
/// starts no other. Whit does not interrupt the transport: cancel it from
/// the application if needed. An unsettled delivery stays frozen and is
/// replayed by the next worker, so stop before closing the database, for
/// example on sign-out.
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start the thread and request a first push, which recovers work left
    /// by an earlier process. `run` receives each job with the runner and
    /// the time to pass to [`Runner::start`]. A panic in `run` counts as
    /// [`Failure::Transient`].
    pub fn spawn(
        runner: Arc<Runner>,
        backoff: Backoff,
        mut run: impl FnMut(Work, &Runner, Instant) -> Report + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut driver = Driver::new(backoff);
        driver.on_event(Event::Resumed, Instant::now());
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                driver,
                paused: false,
                stopped: false,
            }),
            changed: Condvar::new(),
            runner,
        });
        let inner = shared.clone();
        let thread = std::thread::Builder::new()
            .name("whit-sync".into())
            .spawn(move || work(&inner, &mut run))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    pub fn send(&self, event: Event) {
        self.shared.send(event);
    }

    /// A job is running. Memory-only, for the UI.
    pub fn is_syncing(&self) -> bool {
        self.shared.lock().driver.is_syncing()
    }

    /// Waiting for [`Event::Authorized`].
    pub fn is_unauthorized(&self) -> bool {
        self.shared.lock().driver.is_unauthorized()
    }

    /// Start no new job, for example while the OS restricts background
    /// work. A running job finishes. Events are still recorded.
    pub fn pause(&self) {
        self.shared.lock().paused = true;
    }

    /// Undo [`Self::pause`] and send [`Event::Resumed`].
    pub fn resume(&self) {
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
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn work(shared: &Shared, run: &mut impl FnMut(Work, &Runner, Instant) -> Report) {
    let mut state = shared.lock();
    loop {
        if state.stopped {
            return;
        }
        if state.paused {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let now = Instant::now();
        let (job, kind) = match state.driver.poll(now) {
            Next::Push(job) => (job, Work::Push),
            Next::Sync(job) => (job, Work::Sync),
            Next::WaitUntil(at) => {
                state = shared
                    .changed
                    .wait_timeout(state, at.saturating_duration_since(now))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                continue;
            }
            Next::Idle => {
                state = shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner());
                continue;
            }
        };
        drop(state);
        let report = catch_unwind(AssertUnwindSafe(|| run(kind, &shared.runner, now)))
            .unwrap_or_else(|_| Report::default().failed(Failure::Transient));
        state = shared.lock();
        state
            .driver
            .on_event(Event::Completed(job, report), Instant::now());
    }
}
