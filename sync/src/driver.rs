//! Decides when an account's sync should run. The driver is a deterministic
//! state machine: it receives events and the current time, and returns the
//! next job. It never spawns, sleeps, reads a clock or performs I/O. The
//! host's executor runs each job with [`Runner`](crate::Runner) and reports
//! the result back with [`Event::Completed`].
use crate::Batch;
use std::time::{Duration, Instant};

/// Something that can change what the driver should do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// This process committed work to an outbox.
    Scheduled,
    /// Rescan for work committed outside this process's signals, such as
    /// an app extension writing the same database. Hosts call this from
    /// their own cross-process notification. Whit does not poll.
    Wake,
    /// The app launched, returned to the foreground or regained
    /// connectivity. Recover pending deliveries now and reset the backoff.
    Resumed,
    /// The user asked for fresh data: push, pull once, then push again
    /// if anything was scheduled meanwhile.
    Refresh,
    /// Credentials are valid again after [`Failure::Unauthorized`].
    Authorized,
    /// The job last returned by [`Driver::poll`] ended.
    Completed(Report),
}

/// The job to start, or why there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Drain the outboxes with [`Run::next_push`](crate::Run::next_push).
    Push,
    /// Push, pull and drain with [`Run::next_step`](crate::Run::next_step).
    Sync,
    /// Work is pending behind a backoff. Poll again at this instant, or
    /// earlier if another event arrives.
    WaitUntil(Instant),
    /// Nothing to start: no work, a job is still running, or the driver is
    /// waiting for [`Event::Authorized`].
    Idle,
}

/// Why a job ended without finishing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The host stopped the job, for example when the OS suspended the app.
    /// The work is requested again without backoff.
    Interrupted,
    /// The transport or a pull failed in a way that may succeed later.
    Transient,
    /// The account needs new credentials. Nothing runs until
    /// [`Event::Authorized`].
    Unauthorized,
}

/// The outcome of one job, built from its [`Batch`]. The host maps its own
/// errors, including `Decision::Stop` values, to a [`Failure`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// A delivery reached a final decision: sent, rejected, parked or quarantined.
    pub progressed: bool,
    /// A delivery returned `Decision::Retry` and remains queued.
    pub retried: bool,
    /// The scan budget deferred work ([`Batch::exhausted`]).
    pub exhausted: bool,
    pub failure: Option<Failure>,
}

impl Report {
    pub fn from_batch(batch: &Batch) -> Self {
        Self {
            progressed: batch.sent + batch.rejected + batch.parked + batch.quarantined > 0,
            retried: batch.retried > 0,
            exhausted: batch.exhausted(),
            failure: None,
        }
    }

    pub fn failed(self, failure: Failure) -> Self {
        Self {
            failure: Some(failure),
            ..self
        }
    }
}

/// Exponential delay between automatic retries. The first retry waits
/// `initial`, each consecutive failure doubles it, up to `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(300),
        }
    }
}

impl Backoff {
    fn delay(&self, failures: u32) -> Duration {
        let shift = failures.saturating_sub(1).min(31);
        self.initial
            .checked_mul(1 << shift)
            .map_or(self.max, |d| d.min(self.max))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Push,
    Sync,
}

/// One per account, next to its [`Runner`](crate::Runner). Not thread-safe
/// by itself: keep it behind the executor's lock.
#[derive(Debug, Default)]
pub struct Driver {
    backoff: Backoff,
    push: bool,
    sync: bool,
    running: Option<Job>,
    retry_at: Option<Instant>,
    failures: u32,
    unauthorized: bool,
}

impl Driver {
    pub fn new(backoff: Backoff) -> Self {
        Self {
            backoff,
            ..Self::default()
        }
    }

    /// A job returned by [`Self::poll`] has not completed yet. This is
    /// memory-only state: a new process starts idle.
    pub fn is_syncing(&self) -> bool {
        self.running.is_some()
    }

    /// Waiting for [`Event::Authorized`].
    pub fn is_unauthorized(&self) -> bool {
        self.unauthorized
    }

    pub fn on_event(&mut self, event: Event, now: Instant) {
        match event {
            // New intent never waits for an earlier failure's backoff. The
            // failure count is kept, so a repeat failure backs off further.
            Event::Scheduled | Event::Wake => {
                self.push = true;
                self.retry_at = None;
            }
            Event::Resumed => {
                self.push = true;
                self.retry_at = None;
                self.failures = 0;
            }
            Event::Refresh => {
                self.sync = true;
                self.retry_at = None;
            }
            Event::Authorized => {
                self.unauthorized = false;
                self.push = true;
                self.retry_at = None;
                self.failures = 0;
            }
            Event::Completed(report) => self.complete(report, now),
        }
    }

    fn complete(&mut self, report: Report, now: Instant) {
        // A late or duplicate report has no job to finish.
        let Some(job) = self.running.take() else {
            return;
        };
        let backoff = match report.failure {
            Some(failure) => {
                // The job did not finish, so request it again.
                match job {
                    Job::Push => self.push = true,
                    Job::Sync => self.sync = true,
                }
                match failure {
                    Failure::Interrupted => false,
                    Failure::Transient => true,
                    Failure::Unauthorized => {
                        self.unauthorized = true;
                        false
                    }
                }
            }
            None if report.exhausted || report.retried => {
                self.push = true;
                if report.progressed && !report.retried {
                    self.failures = 0;
                }
                // Continue at once only while a budgeted pass makes progress.
                // Otherwise an always-failing delivery would spin.
                !(report.exhausted && report.progressed)
            }
            None => {
                self.failures = 0;
                false
            }
        };
        if backoff {
            self.failures = self.failures.saturating_add(1);
            self.retry_at = Some(now + self.backoff.delay(self.failures));
        }
    }

    /// Start the next job, if any. A returned `Push` or `Sync` is marked as
    /// running until [`Event::Completed`]. Always report completion,
    /// including on cancellation, or the driver stays busy.
    pub fn poll(&mut self, now: Instant) -> Next {
        if self.running.is_some() || self.unauthorized || !(self.push || self.sync) {
            return Next::Idle;
        }
        if let Some(at) = self.retry_at {
            if now < at {
                return Next::WaitUntil(at);
            }
            self.retry_at = None;
        }
        // A sync pushes first, so it also satisfies a pending push.
        let job = if self.sync { Job::Sync } else { Job::Push };
        self.push = false;
        self.sync = false;
        self.running = Some(job);
        match job {
            Job::Push => Next::Push,
            Job::Sync => Next::Sync,
        }
    }
}
