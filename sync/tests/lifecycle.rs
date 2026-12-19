use std::{sync::mpsc, thread, time::Duration};
use whit_sync::{
    Batch, Engine, Failure, Handle, Handler, JobKind, PullOutcome, Report, StepFailure,
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq)]
enum Seen {
    Started(JobKind),
    Push,
    Pull,
    Finished(Report, u32),
}

struct Reentrant {
    handle: Handle,
    seen: mpsc::Sender<Seen>,
    jobs: usize,
}

impl Handler for Reentrant {
    fn started(&mut self, kind: JobKind) {
        self.jobs += 1;
        self.seen.send(Seen::Started(kind)).unwrap();
        if self.jobs == 1 {
            // These requests arrived after the first sync had started.
            for _ in 0..3 {
                self.handle.refresh();
            }
        }
    }

    fn push(&mut self, batch: &mut Batch) -> Result<(), Failure> {
        self.seen.send(Seen::Push).unwrap();
        if self.jobs == 1 {
            batch.unsupported += 1;
        }
        Ok(())
    }

    fn pull(&mut self, batch: &Batch) -> Result<PullOutcome, Failure> {
        self.seen.send(Seen::Pull).unwrap();
        Ok(if batch.unsupported > 0 {
            PullOutcome::Deferred
        } else {
            PullOutcome::Committed
        })
    }

    fn finished(&mut self, report: Report, batch: &Batch) {
        if self.jobs == 2 {
            // A push-only job proves no extra refresh is still queued.
            self.handle.wake();
        }
        self.seen
            .send(Seen::Finished(report, batch.unsupported))
            .unwrap();
    }
}

#[test]
fn callbacks_can_reenter_and_refreshes_coalesce_at_the_job_boundary() {
    use Seen::*;
    let engine = Engine::default();
    let handle = engine.handle();
    for _ in 0..3 {
        handle.refresh();
    }
    let (seen, events) = mpsc::channel();
    let (release, stop) = mpsc::channel::<()>();
    // If a hook deadlocks on the worker lock, the test can still time out
    // without waiting in Worker::drop on the test thread.
    let owner = thread::spawn(move || {
        let worker = engine
            .spawn(Reentrant {
                handle,
                seen,
                jobs: 0,
            })
            .unwrap();
        let _ = stop.recv();
        worker.stop();
    });
    for expected in [
        Started(JobKind::Sync),
        Push,
        Pull,
        Finished(Report::default(), 1),
        Started(JobKind::Sync),
        Push,
        Pull,
        Finished(Report::default().pulled(), 0),
        Started(JobKind::Push),
        Push,
        Finished(Report::default(), 0),
    ] {
        assert_eq!(events.recv_timeout(TIMEOUT), Ok(expected));
    }
    drop(release);
    owner.join().unwrap();
    assert_eq!(events.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

struct Failing {
    fail_push: bool,
    results: mpsc::Sender<(Report, u32, u32)>,
}

impl Handler for Failing {
    fn push(&mut self, batch: &mut Batch) -> Result<(), Failure> {
        batch.sent += 2;
        batch.rejected += 1;
        if self.fail_push {
            return Err(Failure::Unauthorized);
        }
        Ok(())
    }

    fn pull(&mut self, _: &Batch) -> Result<PullOutcome, Failure> {
        Err(Failure::Unauthorized)
    }

    fn finished(&mut self, report: Report, batch: &Batch) {
        self.results
            .send((report, batch.sent, batch.rejected))
            .unwrap();
    }
}

#[test]
fn completion_keeps_delivery_counts_and_identifies_the_failed_phase() {
    for expected in [
        StepFailure::Push(Failure::Unauthorized),
        StepFailure::Pull(Failure::Unauthorized),
    ] {
        let engine = Engine::default();
        engine.handle().refresh();
        let (results, observed) = mpsc::channel();
        let worker = engine
            .spawn(Failing {
                fail_push: matches!(expected, StepFailure::Push(_)),
                results,
            })
            .unwrap();
        let (report, sent, rejected) = observed.recv_timeout(TIMEOUT).unwrap();
        assert_eq!((sent, rejected), (2, 1));
        assert!(report.push.progressed);
        assert!(!report.pulled);
        assert_eq!(report.failure, Some(expected));
        worker.stop();
        assert_eq!(observed.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}
