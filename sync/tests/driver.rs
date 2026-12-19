//! Simulated time only: no test here sleeps or reads the clock after setup.
use std::time::{Duration, Instant};
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Backoff, Decision, Driver, Event, Failure, Next, Outbox, Push, Report, Revision, Runner, SCHEMA,
};

const SECOND: Duration = Duration::from_secs(1);

fn done() -> Report {
    Report {
        progressed: true,
        ..Report::default()
    }
}

#[test]
fn a_write_during_a_job_is_not_lost() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    assert_eq!(driver.poll(t), Next::Push);
    assert!(driver.is_syncing());
    driver.on_event(Event::Scheduled, t);
    // One job at a time.
    assert_eq!(driver.poll(t), Next::Idle);
    driver.on_event(Event::Completed(done()), t + SECOND);
    assert!(!driver.is_syncing());
    assert_eq!(driver.poll(t + SECOND), Next::Push);
    driver.on_event(Event::Completed(done()), t + SECOND);
    assert_eq!(driver.poll(t + SECOND), Next::Idle);
    // A duplicate report finds no job and changes nothing.
    driver.on_event(Event::Completed(done().failed(Failure::Transient)), t);
    assert_eq!(driver.poll(t + SECOND), Next::Idle);
}

#[test]
fn new_work_skips_the_backoff_but_retries_do_not() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    assert_eq!(driver.poll(t), Next::Push);
    driver.on_event(
        Event::Completed(Report::default().failed(Failure::Transient)),
        t,
    );
    assert_eq!(driver.poll(t), Next::WaitUntil(t + SECOND));
    assert_eq!(driver.poll(t + SECOND), Next::Push);
    driver.on_event(
        Event::Completed(Report::default().failed(Failure::Transient)),
        t + SECOND,
    );
    assert_eq!(driver.poll(t + SECOND), Next::WaitUntil(t + 3 * SECOND));

    driver.on_event(Event::Scheduled, t + 2 * SECOND);
    assert_eq!(driver.poll(t + 2 * SECOND), Next::Push);
    // The failure count survives, so the next delay keeps growing.
    driver.on_event(
        Event::Completed(Report::default().failed(Failure::Transient)),
        t + 2 * SECOND,
    );
    assert_eq!(driver.poll(t + 2 * SECOND), Next::WaitUntil(t + 6 * SECOND));

    // Returning to the foreground resets it.
    driver.on_event(Event::Resumed, t + 3 * SECOND);
    assert_eq!(driver.poll(t + 3 * SECOND), Next::Push);
    driver.on_event(
        Event::Completed(Report::default().failed(Failure::Transient)),
        t + 3 * SECOND,
    );
    assert_eq!(driver.poll(t + 3 * SECOND), Next::WaitUntil(t + 4 * SECOND));
}

#[test]
fn delivery_outcomes_choose_between_continuing_and_backing_off() {
    let t = Instant::now();
    let mut driver = Driver::default();
    let mut finish = |report: Report| {
        driver.on_event(Event::Wake, t);
        assert_eq!(driver.poll(t), Next::Push);
        driver.on_event(Event::Completed(report), t);
        let next = driver.poll(t);
        if next == Next::Push {
            driver.on_event(Event::Completed(done()), t);
        }
        next
    };
    // Rejected and parked deliveries are final, so nothing is retried.
    assert_eq!(finish(done()), Next::Idle);
    // A budgeted pass that made progress continues at once.
    let budget = Report {
        exhausted: true,
        ..done()
    };
    assert_eq!(finish(budget), Next::Push);
    assert_eq!(finish(done()), Next::Idle);
    // Retry keeps the request and backs off, even next to progress.
    let retry = Report {
        retried: true,
        ..done()
    };
    assert_eq!(finish(retry), Next::WaitUntil(t + SECOND));
    // A spent budget without progress also backs off.
    let stuck = Report {
        exhausted: true,
        ..Report::default()
    };
    assert_eq!(finish(stuck), Next::WaitUntil(t + 2 * SECOND));
    // An interruption repeats the job without a penalty.
    let interrupted = Report::default().failed(Failure::Interrupted);
    assert_eq!(finish(interrupted), Next::Push);
}

#[test]
fn refresh_and_authorization() {
    let t = Instant::now();
    let mut driver = Driver::default();
    driver.on_event(Event::Scheduled, t);
    driver.on_event(Event::Refresh, t);
    // A sync pushes first, so it covers the pending push.
    assert_eq!(driver.poll(t), Next::Sync);
    driver.on_event(
        Event::Completed(Report::default().failed(Failure::Unauthorized)),
        t,
    );
    assert!(driver.is_unauthorized());
    for event in [Event::Scheduled, Event::Wake, Event::Resumed] {
        driver.on_event(event, t);
        assert_eq!(driver.poll(t + 3600 * SECOND), Next::Idle);
    }
    driver.on_event(Event::Authorized, t);
    // The interrupted sync is requested again.
    assert_eq!(driver.poll(t), Next::Sync);
    driver.on_event(Event::Completed(done()), t);
    assert_eq!(driver.poll(t), Next::Idle);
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
}

/// A remote API and an outbox, reduced to what the driver can observe.
struct World {
    rng: Rng,
    pending: Vec<Item>,
    delivered: usize,
    network_from: Duration,
}

impl World {
    fn run(&mut self, at: Duration) -> Report {
        if at < self.network_from {
            return Report::default().failed(Failure::Transient);
        }
        // Like `Deliveries`, one run visits every queued item once.
        let before = self.pending.len();
        self.pending
            .retain(|item| item.poison || at < item.accepted_from);
        let delivered = before - self.pending.len();
        self.delivered += delivered;
        Report {
            progressed: delivered > 0,
            retried: !self.pending.is_empty(),
            // A deferred concurrent wake.
            exhausted: self.rng.below(5) == 0,
            failure: None,
        }
    }
}

const HORIZON: Duration = Duration::from_secs(3 * 3600);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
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
    /// Set when an event requested work while no job was running.
    must_start: bool,
    runs: Vec<Duration>,
    last_delivery: Duration,
    /// When the server accepts every non-failing item written so far.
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
        };
        if rng.below(2) == 0 {
            world.pending.push(Item {
                accepted_from: Duration::ZERO,
                poison: true,
            });
            events.push((Duration::ZERO, Event::Resumed));
        }
        Self {
            seed,
            start: Instant::now(),
            now: Duration::ZERO,
            driver: Driver::new(Backoff {
                initial: SECOND,
                max: MAX_BACKOFF,
            }),
            world,
            rng,
            events,
            written: 0,
            must_start: false,
            runs: Vec::new(),
            last_delivery: Duration::ZERO,
            accepted: Duration::ZERO,
        }
    }

    fn deliver_due(&mut self) {
        while self.events.last().is_some_and(|(at, _)| *at <= self.now) {
            let (_, event) = self.events.pop().unwrap();
            if event == Event::Scheduled {
                self.written += 1;
                let accepted_from = self.now + Duration::from_secs(self.rng.below(600));
                self.accepted = self.accepted.max(accepted_from);
                self.world.pending.push(Item {
                    accepted_from,
                    poison: false,
                });
            }
            self.must_start |= !self.driver.is_syncing();
            self.driver.on_event(event, self.start + self.now);
        }
    }

    /// False once the driver is idle with no events left, or at the horizon.
    fn step(&mut self) -> bool {
        self.deliver_due();
        let (seed, now) = (self.seed, self.now);
        match self.driver.poll(self.start + now) {
            Next::Push | Next::Sync => {
                self.must_start = false;
                let delivered = self.world.delivered;
                let report = self.world.run(now);
                if self.world.delivered > delivered {
                    self.last_delivery = now;
                }
                self.runs.push(now);
                self.now += JOB;
                // Writes during the job race with its completion.
                self.deliver_due();
                self.must_start = false;
                self.driver
                    .on_event(Event::Completed(report), self.start + self.now);
            }
            Next::WaitUntil(at) => {
                assert!(!self.must_start, "seed {seed}: new work waited at {now:?}");
                let at = at - self.start;
                assert!(at > now, "seed {seed}: no progress at {now:?}");
                self.now = self.events.last().map_or(at, |(next, _)| at.min(*next));
            }
            Next::Idle => {
                assert!(
                    !self.must_start,
                    "seed {seed}: new work was dropped at {now:?}"
                );
                match self.events.last() {
                    Some((next, _)) => self.now = *next,
                    None => return false,
                }
            }
        }
        self.now < HORIZON
    }
}

#[test]
fn simulated_failures_and_races_still_deliver_everything() {
    for seed in 0..500 {
        let mut sim = Simulation::new(seed);
        let last_event = sim.events.first().map_or(Duration::ZERO, |(at, _)| *at);
        let events = sim.events.len() as u64;
        let mut steps = 0;
        while sim.step() {
            steps += 1;
            assert!(steps < 100_000, "seed {seed}: the executor spun");
        }
        let World {
            pending, delivered, ..
        } = &sim.world;
        let accepted = sim.accepted.max(sim.world.network_from).max(last_event);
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
        // Repeated failures settle at the maximum backoff instead of spinning.
        let quiet = sim.runs.iter().filter(|at| **at > accepted).count() as u64;
        let bound = (HORIZON - accepted).as_secs() / MAX_BACKOFF.as_secs() + 12;
        assert!(
            quiet <= bound,
            "seed {seed}: {quiet} runs after {accepted:?}"
        );
        // While offline, each event can start one run and a reset backoff
        // climbs back to the maximum in a few steps. Nothing else retries.
        let offline = sim.world.network_from;
        let failing = sim.runs.iter().filter(|at| **at < offline).count() as u64;
        let bound = events * 10 + offline.as_secs() / MAX_BACKOFF.as_secs() + 12;
        assert!(
            failing <= bound,
            "seed {seed}: {failing} runs while offline"
        );
        if pending.is_empty() {
            assert!(!sim.driver.is_syncing(), "seed {seed}");
        }
    }
}

#[test]
fn drives_a_real_outbox_with_a_simulated_clock() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("test.db"), Config::default(), &[SCHEMA]).unwrap();
    let runner = Runner::default();
    let mut driver = Driver::default();
    let start = Instant::now();
    db.write(|tx| {
        NOTES.schedule(tx, "a".into(), "user")?;
        NOTES.schedule(tx, "b".into(), "user")
    })
    .unwrap();
    driver.on_event(Event::Scheduled, start);
    let mut now = start;
    let mut failures = 2;
    let mut sent = Vec::new();
    loop {
        match driver.poll(now) {
            Next::Push => {
                let mut run = runner.start();
                while let Some(batch) = run.next_push() {
                    let mut pending = NOTES.deliveries(&db, &Sink, batch);
                    while let Some(delivery) = pending.next().unwrap() {
                        let key = delivery.request().0.clone();
                        // The transport keeps failing for "a" only.
                        let accepted = key != "a" || failures == 0;
                        failures -= u32::from(!accepted);
                        if accepted {
                            sent.push((key, now - start));
                        }
                        delivery.settle(accepted).unwrap();
                    }
                }
                driver.on_event(Event::Completed(Report::from_batch(&run.batch)), now);
            }
            Next::WaitUntil(at) => now = at,
            Next::Idle => break,
            Next::Sync => unreachable!(),
        }
    }
    assert_eq!(
        sent,
        [("b".into(), Duration::ZERO), ("a".into(), 3 * SECOND)]
    );
    let left: i64 = db
        .read(|tx| tx.one("SELECT count(*) FROM sync_outbox", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(left, 0);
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
