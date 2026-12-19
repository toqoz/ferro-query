//! Decides when an account's sync should run. The driver is a deterministic
//! state machine: it receives events and the current time, and returns the
//! next job. It never spawns, sleeps, reads a clock or performs I/O. The
//! host's executor runs each job with [`Runner`](crate::Runner) and reports
//! the result back with [`Event::Completed`].
//!
//! New work and earlier failures are tracked separately. New work starts a
//! push at once. A failed delivery, a failed pull and a failed job each keep
//! their own retry deadline, which new work does not move.
use crate::Batch;
use std::time::{Duration, Instant};

/// The time source for retry deadlines. Replace it to test with simulated time.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// [`Instant::now`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

impl<F: Fn() -> Instant + Send + Sync> Clock for F {
    fn now(&self) -> Instant {
        self()
    }
}
use whit_sqlite::Error;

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
    /// connectivity. Push now and forget job and outage backoffs. Call
    /// [`Runner::retry_now`](crate::Runner::retry_now) as well to make
    /// failed deliveries due.
    Resumed,
    /// The user asked for fresh data: push, pull once, then push again
    /// if anything was scheduled meanwhile.
    Refresh,
    /// New credentials are in place. A job started with older credentials
    /// that reports [`Failure::Unauthorized`] no longer stops the driver.
    Authorized,
    /// A job returned by [`Driver::poll`] ended. Reports for any other job,
    /// such as a duplicate or a late one, are ignored.
    Completed(Job, Report),
}

/// Identifies one started job. Pass it back in [`Event::Completed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Job(u64);

/// The job to start, or why there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Drain the outboxes with [`Run::next_push`](crate::Run::next_push).
    Push(Job),
    /// Push, pull and drain with [`Run::next_step`](crate::Run::next_step).
    Sync(Job),
    /// Work is pending behind a deadline. Poll again at this instant, or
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
    /// The job is requested again without backoff.
    Interrupted,
    /// This job failed as a whole and may succeed later, such as a pull
    /// that timed out. The job retries after a backoff. New work still
    /// pushes at once. Report a single failed delivery as
    /// `Decision::Retry` instead.
    Transient,
    /// The service or network is unavailable for every request. Nothing
    /// runs until the backoff ends or [`Event::Resumed`], new work included.
    Outage,
    /// The credentials this job started with were refused. Nothing runs
    /// until [`Event::Authorized`], unless newer credentials already arrived.
    Unauthorized,
}

/// Which phase of a job ended it early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepFailure {
    Push(Failure),
    Pull(Failure),
}

impl StepFailure {
    pub fn failure(self) -> Failure {
        match self {
            Self::Push(f) | Self::Pull(f) => f,
        }
    }
}

/// What the push phases of a job did. Independent of how a pull ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PushReport {
    /// A delivery reached a final decision: sent, rejected, parked or quarantined.
    pub progressed: bool,
    /// The scan budget left work behind ([`Batch::exhausted`]).
    pub exhausted: bool,
}

/// The outcome of one job. The host maps its own errors, including
/// `Decision::Stop` values, to a [`Failure`] of the phase that ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub push: PushReport,
    /// A sync job committed its pull. False with no `failure` means the
    /// host held the pull back on purpose: it waits for the next
    /// [`Event::Refresh`] instead of running again at once, and earlier
    /// pull retries are dropped.
    pub pulled: bool,
    /// The runner's earliest retry deadline for a failed delivery at the
    /// end of the job ([`Batch::next_retry`]). The driver follows it as is.
    pub next_retry: Option<Instant>,
    pub failure: Option<StepFailure>,
}

impl Report {
    pub fn from_batch(batch: &Batch) -> Self {
        Self {
            push: PushReport {
                progressed: batch.sent + batch.rejected + batch.parked + batch.quarantined > 0,
                exhausted: batch.exhausted(),
            },
            pulled: false,
            next_retry: batch.next_retry(),
            failure: None,
        }
    }

    pub fn pulled(self) -> Self {
        Self {
            pulled: true,
            ..self
        }
    }

    pub fn failed(self, failure: StepFailure) -> Self {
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
    initial: Duration,
    max: Duration,
}

impl Default for Backoff {
    /// One second, doubling up to five minutes.
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(300),
        }
    }
}

impl Backoff {
    /// The longest accepted `max`.
    pub const LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

    /// Requires `0 < initial <= max <= LIMIT`, so retries never spin and
    /// deadlines never overflow.
    pub fn new(initial: Duration, max: Duration) -> Result<Self, Error> {
        if initial.is_zero() || initial > max || max > Self::LIMIT {
            return Err(Error::Invalid(
                "backoff requires 0 < initial <= max <= 1 day",
            ));
        }
        Ok(Self { initial, max })
    }

    pub fn initial(&self) -> Duration {
        self.initial
    }

    pub fn max(&self) -> Duration {
        self.max
    }

    /// The deadline after `failures` consecutive failures, counted from 1.
    pub fn after(&self, now: Instant, failures: u32) -> Instant {
        let mut delay = self.initial;
        for _ in 1..failures {
            if delay >= self.max {
                break;
            }
            delay = delay.saturating_mul(2);
        }
        now + delay.min(self.max)
    }
}

/// The work requested when a job starts. A sync can still defer its pull.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Push,
    Sync,
}

#[derive(Clone, Copy, Debug)]
struct Running {
    job: Job,
    kind: JobKind,
    credentials: u64,
    connection: u64,
}

/// Consecutive failures of one delivery or job kind. The count lasts
/// until that thing succeeds or is reset, and sets how long the next
/// backoff is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Failures(u32);

impl Failures {
    /// Count one more failure and return when the next attempt may start.
    pub(crate) fn record(&mut self, backoff: &Backoff, now: Instant) -> NotBefore {
        self.0 = self.0.saturating_add(1);
        NotBefore(backoff.after(now, self.0))
    }
}

/// The earliest time an attempt may start. It gates attempts until the
/// backoff ends, and reading it does not use it up. It never wakes anyone:
/// that is what an [`Alarm`] is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotBefore(Instant);

impl NotBefore {
    pub(crate) fn now(now: Instant) -> Self {
        Self(now)
    }

    pub(crate) fn allows(self, now: Instant) -> bool {
        self.0 <= now
    }

    pub(crate) fn alarm(self) -> Alarm {
        Alarm(Some(self.0))
    }

    fn until(self, now: Instant) -> Option<Instant> {
        (!self.allows(now)).then_some(self.0)
    }
}

/// When to start a job for a retry. It fires once: the job that acts on
/// it takes it, so a deadline in the past cannot start jobs repeatedly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Alarm(Option<Instant>);

impl Alarm {
    pub(crate) fn at(self) -> Option<Instant> {
        self.0
    }

    pub(crate) fn is_set(self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn is_due(self, now: Instant) -> bool {
        self.0.is_some_and(|at| at <= now)
    }

    /// Take the alarm if it went off by `now`.
    pub(crate) fn take_due(&mut self, now: Instant) -> bool {
        let due = self.is_due(now);
        if due {
            self.0 = None;
        }
        due
    }

    pub(crate) fn take(&mut self) {
        self.0 = None;
    }
}

/// A job kind that failed as a whole: its failure count and the alarm
/// that starts its retry.
#[derive(Clone, Copy, Debug, Default)]
struct JobRetry {
    failures: Failures,
    alarm: Alarm,
}

impl JobRetry {
    fn fail(&mut self, backoff: &Backoff, now: Instant) {
        self.alarm = self.failures.record(backoff, now).alarm();
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Every request is failing. New work waits too, until `until` passes or
/// the connection is resumed.
#[derive(Clone, Copy, Debug, Default)]
struct Outage {
    failures: Failures,
    until: Option<NotBefore>,
}

impl Outage {
    fn fail(&mut self, backoff: &Backoff, now: Instant) {
        self.until = Some(self.failures.record(backoff, now));
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// One per account, next to its [`Runner`](crate::Runner). Not thread-safe
/// by itself: keep it behind the executor's lock.
#[derive(Debug, Default)]
pub struct Driver {
    backoff: Backoff,
    /// New work that has not been pushed yet.
    push: bool,
    /// A requested sync that has not started yet.
    sync: bool,
    /// The runner's earliest alarm for a failed delivery.
    deliveries: Alarm,
    /// A push that failed as a whole, or spent its budget without progress.
    push_retry: JobRetry,
    /// A sync that failed as a whole, usually its pull.
    sync_retry: JobRetry,
    outage: Outage,
    running: Option<Running>,
    next_job: u64,
    credentials: u64,
    connection: u64,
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
            Event::Scheduled | Event::Wake => self.push = true,
            Event::Resumed => {
                self.connection += 1;
                self.push = true;
                self.push_retry.reset();
                self.outage.reset();
                // A pending pull retry runs now. One already running has
                // taken its alarm, but its failures before reconnecting
                // no longer count either.
                self.sync |= self.sync_retry.alarm.is_set();
                self.sync_retry.reset();
            }
            Event::Refresh => self.sync = true,
            Event::Authorized => {
                self.credentials += 1;
                self.unauthorized = false;
                self.push = true;
            }
            Event::Completed(job, report) => self.complete(job, report, now),
        }
    }

    fn complete(&mut self, job: Job, report: Report, now: Instant) {
        let Some(running) = self.running.filter(|r| r.job == job) else {
            return;
        };
        self.running = None;
        // The runner owns delivery alarms and reports the earliest one it
        // still holds. Alarms this job took are not in it.
        self.deliveries = Alarm(report.next_retry);
        let failure = report.failure.map(StepFailure::failure);
        if failure != Some(Failure::Outage) {
            self.outage.reset();
        }
        let again = failure.is_some_and(|f| self.failed(f, running, now));
        // The push outcome does not depend on how a later pull ended.
        match report.failure {
            Some(StepFailure::Push(f)) => {
                if f == Failure::Transient {
                    self.push_retry.fail(&self.backoff, now);
                }
                self.push |= again;
            }
            _ if report.push.exhausted && !report.push.progressed => {
                // Spending the budget without progress must not spin.
                self.push_retry.fail(&self.backoff, now);
            }
            _ => {
                self.push_retry.reset();
                self.push |= report.push.exhausted;
            }
        }
        if running.kind == JobKind::Sync {
            if report.pulled || failure.is_none() {
                // A pull, or one the host skipped on purpose, for example
                // while a request in a newer format is queued. A skip ends
                // this refresh along with any earlier retry and its
                // failures: rerunning it at once would spin, so the pull
                // waits for the next `Refresh`.
                self.sync_retry.reset();
            } else if failure == Some(Failure::Transient) {
                self.sync_retry.fail(&self.backoff, now);
            } else {
                // Interrupted, or held back by an outage or credentials.
                self.sync = true;
            }
        }
    }

    /// Record a failure that affects every job. True if the failed job
    /// should run again as soon as nothing else holds it back.
    fn failed(&mut self, failure: Failure, running: Running, now: Instant) -> bool {
        match failure {
            Failure::Interrupted => true,
            Failure::Transient => false,
            Failure::Outage => {
                // A request sent before reconnecting says nothing about
                // the new connection: retry once at once.
                if running.connection == self.connection {
                    self.outage.fail(&self.backoff, now);
                }
                true
            }
            Failure::Unauthorized => {
                // Credentials replaced during the job are not known to be bad.
                self.unauthorized |= running.credentials == self.credentials;
                true
            }
        }
    }

    /// Start the next job, if any. A returned job is running until its
    /// [`Event::Completed`]. Always report completion, including on
    /// cancellation, or the driver stays busy.
    pub fn poll(&mut self, now: Instant) -> Next {
        if self.running.is_some() || self.unauthorized {
            return Next::Idle;
        }
        let pending = self.push
            || self.sync
            || self.deliveries.is_set()
            || self.push_retry.alarm.is_set()
            || self.sync_retry.alarm.is_set();
        if !pending {
            return Next::Idle;
        }
        if let Some(until) = self.outage.until.and_then(|u| u.until(now)) {
            return Next::WaitUntil(until);
        }
        let kind = if self.sync || self.sync_retry.alarm.is_due(now) {
            JobKind::Sync
        } else if self.push || self.push_retry.alarm.is_due(now) || self.deliveries.is_due(now) {
            JobKind::Push
        } else {
            let due = earliest(
                earliest(self.sync_retry.alarm.at(), self.push_retry.alarm.at()),
                self.deliveries.at(),
            );
            return due.map_or(Next::Idle, Next::WaitUntil);
        };
        // A sync pushes first, so it also takes any pending push and every
        // push alarm that went off. Each alarm starts one job: the job's
        // report decides whether another follows.
        self.push = false;
        self.push_retry.alarm.take_due(now);
        self.deliveries.take_due(now);
        if kind == JobKind::Sync {
            self.sync = false;
            self.sync_retry.alarm.take_due(now);
        }
        self.next_job += 1;
        let job = Job(self.next_job);
        self.running = Some(Running {
            job,
            kind,
            credentials: self.credentials,
            connection: self.connection,
        });
        match kind {
            JobKind::Push => Next::Push(job),
            JobKind::Sync => Next::Sync(job),
        }
    }
}
