//! Simulated time only: no test here sleeps or reads the clock after setup.
use std::time::{Duration, Instant};
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Backoff, Decision, Driver, Event, Failure, Job, Next, Outbox, Push, Report, Revision, Runner,
    SCHEMA,
};

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

fn done() -> Report {
    Report {
        progressed: true,
        ..Report::default()
    }
}

fn failed(failure: Failure) -> Report {
    Report::default().failed(failure)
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
    driver.on_event(Event::Completed(job, failed(Failure::Transient)), t);
    driver.on_event(Event::Scheduled, t);
    // New work pushes only. The pull waits for its own deadline.
    let job = push(&mut driver, t);
    driver.on_event(Event::Completed(job, done()), t);
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    let job = sync(&mut driver, t + SECOND);
    driver.on_event(
        Event::Completed(job, failed(Failure::Transient)),
        t + SECOND,
    );
    assert_eq!(driver.poll(t + SECOND), Next::WaitUntil(t + 3 * SECOND));
    // Returning to the foreground retries it now.
    driver.on_event(Event::Resumed, t + 2 * SECOND);
    let job = sync(&mut driver, t + 2 * SECOND);
    driver.on_event(Event::Completed(job, done()), t + 2 * SECOND);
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
        exhausted: true,
        ..done()
    };
    assert!(matches!(finish(budget), Next::Push(_)));
    // A spent budget without progress backs off, and keeps backing off.
    let stuck = Report {
        exhausted: true,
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
        let start = Instant::now();
        let clock = std::sync::Arc::new(std::sync::Mutex::new(start));
        let time = clock.clone();
        Self {
            db: Database::open(dir.path().join("test.db"), Config::default(), &[SCHEMA]).unwrap(),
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
        loop {
            let job = match self.driver.poll(now) {
                Next::Push(job) => job,
                next => return next,
            };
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
            self.driver.on_event(Event::Completed(job, report), now);
        }
    }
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
    due: Duration,
}

const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// A remote API and a `Runner`, reduced to what the driver can observe.
struct World {
    rng: Rng,
    pending: Vec<Item>,
    delivered: usize,
    network_from: Duration,
    pull_from: Duration,
    poison_attempts: Vec<Duration>,
}

impl World {
    fn delay(failures: u32) -> Duration {
        (SECOND * (1 << failures.saturating_sub(1).min(20))).min(MAX_BACKOFF)
    }

    fn run(&mut self, at: Duration, sync: bool) -> (Report, bool) {
        // Like `Deliveries`, one run visits every queued item once and
        // skips those whose retry deadline has not come.
        let (mut progressed, mut next_retry) = (false, None::<Duration>);
        let mut delivered = 0;
        for item in &mut self.pending {
            if item.due > at {
                next_retry = Some(next_retry.map_or(item.due, |d| d.min(item.due)));
                continue;
            }
            if item.poison {
                self.poison_attempts.push(at);
            }
            if item.poison || at < item.accepted_from || at < self.network_from {
                item.failures += 1;
                item.due = at + Self::delay(item.failures);
                next_retry = Some(next_retry.map_or(item.due, |d| d.min(item.due)));
            } else {
                item.failures = u32::MAX;
                progressed = true;
                delivered += 1;
            }
        }
        self.pending.retain(|item| item.failures != u32::MAX);
        self.delivered += delivered;
        let report = Report {
            progressed,
            // A deferred concurrent wake.
            exhausted: progressed && self.rng.below(5) == 0,
            next_retry: next_retry.map(|d| START.with(|s| *s) + d),
            failure: None,
        };
        let pulled = sync && at >= self.pull_from && at >= self.network_from;
        if sync && !pulled {
            return (report.failed(Failure::Transient), false);
        }
        (report, pulled)
    }

    fn retry_now(&mut self) {
        for item in &mut self.pending {
            item.failures = 0;
            item.due = Duration::ZERO;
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
            poison_attempts: Vec::new(),
        };
        if rng.below(2) == 0 {
            world.pending.push(Item {
                accepted_from: Duration::ZERO,
                poison: true,
                failures: 0,
                due: Duration::ZERO,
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
        let (report, pulled) = self.world.run(now, sync);
        if self.world.delivered > delivered {
            self.last_delivery = now;
        }
        if pulled {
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
