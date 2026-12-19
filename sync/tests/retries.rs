//! The real `Runner`, `Driver` and SQLite outbox under random faults, on a
//! simulated clock. Unlike the model in `tests/driver.rs`, nothing about
//! the runner's retry bookkeeping is imitated here.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Backoff, Decision, Driver, Event, Failure, Next, Outbox, Pull, Push, Report, Revision, Runner,
    SCHEMA, Step, StepFailure,
};

const NOTES: Outbox<String, String> = Outbox::new("notes");
const FEED: Pull = Pull::new("feed");
const SECOND: Duration = Duration::from_secs(1);
/// Faults stop here. Credentials are renewed at the same time.
const FAULTS: Duration = Duration::from_secs(10 * 60);
/// `Backoff::default().max()`, plus time for the last jobs.
const SETTLE: Duration = Duration::from_secs(300 + 10);
/// Further jobs that start at one instant without any progress. The
/// driver may retry once at once, for example after a stale outage. A
/// deadline in the past must not start more.
const STALL: u32 = 2;

/// A SQLite trigger refuses acknowledgements while `faults.ack` is set.
const ACK_FAULT: &str = "CREATE TABLE faults(ack INTEGER NOT NULL);
INSERT INTO faults VALUES(0);
CREATE TRIGGER fail_ack BEFORE DELETE ON sync_outbox WHEN (SELECT ack FROM faults)
BEGIN SELECT RAISE(ABORT, 'cannot save acknowledgement'); END;";

#[derive(Clone, Copy, Debug)]
enum Answer {
    Done,
    Retry,
    Stop(Failure),
}

struct Remote;
impl Push<String, String> for Remote {
    type Error = Error;
    type Reply = Answer;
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
        answer: Answer,
        _: Revision,
    ) -> Result<Decision<Error>, Error> {
        Ok(match answer {
            Answer::Done => Decision::Done,
            Answer::Retry => Decision::Retry,
            Answer::Stop(_) => Decision::Stop(Error::Invalid("stop")),
        })
    }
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
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

struct World {
    db: std::rc::Rc<Database>,
    runner: Runner,
    driver: Driver,
    rng: Rng,
    start: Instant,
    clock: Arc<Mutex<Instant>>,
    cursor: i64,
    jobs: u32,
    /// Hold every pull back, as for a request in a newer format.
    hold_pulls: bool,
}

impl World {
    fn new(dir: &tempfile::TempDir, seed: u64) -> Self {
        let start = Instant::now();
        let clock = Arc::new(Mutex::new(start));
        let time = clock.clone();
        Self {
            db: std::rc::Rc::new(
                Database::open(
                    dir.path().join("test.db"),
                    Config::default(),
                    &[SCHEMA, ACK_FAULT],
                )
                .unwrap(),
            ),
            runner: Runner::with_clock(Backoff::default(), Arc::new(move || *time.lock().unwrap())),
            driver: Driver::default(),
            rng: Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            start,
            clock,
            cursor: 0,
            jobs: 0,
            hold_pulls: false,
        }
    }

    fn now(&self) -> Instant {
        *self.clock.lock().unwrap()
    }

    fn elapsed(&self) -> Duration {
        self.now() - self.start
    }

    fn faulty(&self) -> bool {
        self.elapsed() < FAULTS
    }

    fn advance(&self, by: Duration) {
        *self.clock.lock().unwrap() += by;
    }

    fn event(&mut self, event: Event) {
        if event == Event::Resumed {
            self.runner.retry_now();
        }
        let now = self.now();
        self.driver.on_event(event, now);
    }

    fn pending(&self) -> i64 {
        self.db
            .read(|tx| tx.one("SELECT count(*) FROM sync_outbox", [], |r| r.get(0)))
            .unwrap()
    }

    /// Something outside the sync loop happens.
    fn outside(&mut self) {
        match self.rng.below(10) {
            0..=4 => {
                let key = format!("k{}", self.rng.below(6));
                self.db.write(|tx| NOTES.schedule(tx, key, "user")).unwrap();
                self.event(Event::Scheduled);
            }
            5 => self.event(Event::Refresh),
            6 if self.faulty() => self.event(Event::Resumed),
            7 if self.faulty() => self.event(Event::Authorized),
            8 if self.faulty() => self.hold_pulls = !self.hold_pulls,
            _ => {}
        }
    }

    /// The server's answer to one request.
    fn answer(&mut self) -> Answer {
        if !self.faulty() {
            return Answer::Done;
        }
        match self.rng.below(10) {
            0..=3 => Answer::Done,
            4..=6 => Answer::Retry,
            7 => Answer::Stop(Failure::Transient),
            8 => Answer::Stop(Failure::Outage),
            _ => Answer::Stop(Failure::Unauthorized),
        }
    }

    fn set_ack_fault(&self, on: bool) {
        self.db
            .write(|tx| tx.execute("UPDATE faults SET ack=?1", [on]))
            .unwrap();
    }

    /// The pull imports a remote deletion of a request, frozen or not.
    fn pull(&mut self) -> Result<(), Failure> {
        if self.faulty() && self.rng.chance(20) {
            return Err(Failure::Transient);
        }
        let victim = format!("k{}", self.rng.below(6));
        let remove = self.rng.chance(30);
        let from = self.cursor;
        // Only acknowledgements fail, not the import.
        let ack_fault: bool = self
            .db
            .read(|tx| tx.one("SELECT ack FROM faults", [], |r| r.get(0)))
            .unwrap();
        if ack_fault {
            self.set_ack_fault(false);
        }
        FEED.commit(&*self.db, from, from + 1, |tx| {
            if remove {
                tx.execute(
                    "DELETE FROM sync_outbox WHERE queue='notes' AND target=?1",
                    [&victim],
                )?;
            }
            Ok(())
        })
        .unwrap();
        if ack_fault {
            self.set_ack_fault(true);
        }
        self.cursor += 1;
        // A slow pull lets retry deadlines pass during the job.
        let took = SECOND * self.rng.below(3) as u32;
        self.advance(took);
        Ok(())
    }

    /// Run one job the way a host would, with the real runner.
    fn job(&mut self, sync: bool) -> Report {
        self.jobs += 1;
        let runner = std::mem::take(&mut self.runner);
        let mut run = runner.start();
        if self.rng.chance(30) {
            run.limit_scans(1);
        }
        let mut failure = None;
        let mut pulled = false;
        if self.faulty() && self.rng.chance(5) {
            // The step fails before it opens the queue.
            let _ = run.next_push();
            failure = Some(StepFailure::Push(Failure::Transient));
        }
        let ack_fault = self.faulty() && self.rng.chance(10);
        if ack_fault {
            self.set_ack_fault(true);
        }
        let db = self.db.clone();
        'steps: while failure.is_none() {
            let step = if sync {
                run.next_step()
            } else {
                run.next_push().map(Step::Push)
            };
            match step {
                None => break,
                Some(Step::Push(batch)) => {
                    let mut pending = NOTES.deliveries(&*db, &Remote, batch);
                    while let Some(delivery) = pending.next().unwrap() {
                        let took = SECOND * self.rng.below(2) as u32;
                        self.advance(took);
                        let answer = self.answer();
                        if delivery.settle(answer).is_err() {
                            let f = match answer {
                                Answer::Stop(f) => f,
                                // The acknowledgement rolled back.
                                _ => Failure::Transient,
                            };
                            failure = Some(StepFailure::Push(f));
                            break 'steps;
                        }
                    }
                }
                Some(Step::Pull(_)) => {
                    // The host may also hold the pull back on purpose,
                    // which neither pulls nor fails.
                    if !self.hold_pulls {
                        match self.pull() {
                            Ok(()) => pulled = true,
                            Err(f) => failure = Some(StepFailure::Pull(f)),
                        }
                    }
                    if self.faulty() && self.rng.chance(30) {
                        // A write during the pull asks this run for
                        // another push through `Runner::notify` alone, so
                        // the driver does not hear of it.
                        let key = format!("k{}", self.rng.below(6));
                        db.write(|tx| NOTES.schedule(tx, key, "user")).unwrap();
                        runner.notify();
                    }
                }
            }
        }
        if ack_fault {
            self.set_ack_fault(false);
        }
        let mut report = Report::from_batch(&run.batch);
        if pulled {
            report = report.pulled();
        }
        if let Some(f) = failure {
            report = report.failed(f);
        }
        drop(run);
        self.runner = runner;
        report
    }
}

fn simulate(seed: u64) {
    let dir = tempfile::tempdir().unwrap();
    let mut world = World::new(&dir, seed);
    world.event(Event::Resumed);
    let mut stalled = (world.now(), 0);
    let mut renewed = false;
    while world.elapsed() < FAULTS + SETTLE {
        if !renewed && !world.faulty() {
            // Faults are over. New credentials replace refused ones.
            renewed = true;
            world.hold_pulls = false;
            world.event(Event::Authorized);
        }
        // Outside events arrive at random times between jobs.
        let gap = Duration::from_millis(world.rng.below(4000));
        let now = world.now();
        let next = world.driver.poll(now);
        let (job, sync) = match next {
            Next::Push(job) => (job, false),
            Next::Sync(job) => (job, true),
            Next::WaitUntil(at) => {
                world.advance((at - now).min(gap));
                if world.faulty() {
                    world.outside();
                }
                continue;
            }
            Next::Idle => {
                // Only a delivery the runner can attempt again may use up
                // an alarm, so idling leaves nothing behind unless the
                // driver waits for new credentials.
                assert!(
                    world.driver.is_unauthorized() || world.pending() == 0,
                    "seed {seed}: idle with requests left at {:?}",
                    world.elapsed()
                );
                world.advance(gap);
                if world.faulty() {
                    world.outside();
                }
                continue;
            }
        };
        let report = world.job(sync);
        let end = world.now();
        world.driver.on_event(Event::Completed(job, report), end);
        if report.push.progressed || report.pulled || end != stalled.0 {
            stalled = (end, 0);
        } else {
            stalled.1 += 1;
            assert!(
                stalled.1 <= STALL,
                "seed {seed}: jobs repeat without progress at {:?}",
                world.elapsed()
            );
        }
    }
    assert_eq!(
        world.pending(),
        0,
        "seed {seed}: requests left {SETTLE:?} after the faults ended"
    );
    assert!(world.jobs > 10, "seed {seed}: only {} jobs", world.jobs);
}

#[test]
fn random_faults_with_the_real_runner_still_deliver_everything() {
    // Each seed is independent and mostly waits on SQLite.
    const THREADS: u64 = 4;
    std::thread::scope(|scope| {
        for first in 0..THREADS {
            scope.spawn(move || {
                for seed in (first..100).step_by(THREADS as usize) {
                    simulate(seed);
                }
            });
        }
    });
}
