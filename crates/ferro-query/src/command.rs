//! Synchronous write boundary shared by native command handles.
use crate::changes::{ChangeBus, Changes};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Concurrency {
    Reject,
    Parallel,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommandError<E> {
    Busy,
    Failed(E),
}

/// Share one instance per operation and session. The writer must commit its
/// transaction before returning Ok. The gate does not provide idempotency.
pub struct Command<I, O, E> {
    bus: ChangeBus,
    policy: Concurrency,
    running: AtomicBool,
    write: Box<dyn Fn(I) -> Result<O, E> + Send + Sync>,
    mark: Mark<I>,
}

enum Mark<I> {
    All(fn(&mut Changes)),
    Scoped(fn(&mut Changes, &I)),
}

struct Permit<'a>(&'a AtomicBool);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl<I, O, E> Command<I, O, E> {
    pub fn new(
        bus: ChangeBus,
        policy: Concurrency,
        mark: fn(&mut Changes),
        write: impl Fn(I) -> Result<O, E> + Send + Sync + 'static,
    ) -> Self {
        Self {
            bus,
            policy,
            running: AtomicBool::new(false),
            write: Box::new(write),
            mark: Mark::All(mark),
        }
    }

    pub fn scoped(
        bus: ChangeBus,
        policy: Concurrency,
        mark: fn(&mut Changes, &I),
        write: impl Fn(I) -> Result<O, E> + Send + Sync + 'static,
    ) -> Self {
        Self {
            bus,
            policy,
            running: AtomicBool::new(false),
            write: Box::new(write),
            mark: Mark::Scoped(mark),
        }
    }

    pub fn execute(&self, input: I) -> Result<O, CommandError<E>> {
        let _permit = match self.policy {
            Concurrency::Parallel => None,
            Concurrency::Reject => {
                self.running
                    .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                    .map_err(|_| CommandError::Busy)?;
                Some(Permit(&self.running))
            }
        };
        self.bus.commit(|changes| {
            match self.mark {
                Mark::All(mark) => mark(changes),
                Mark::Scoped(mark) => mark(changes, &input),
            }
            (self.write)(input).map_err(CommandError::Failed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        any::TypeId,
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };

    struct Products;
    struct Counts;

    #[test]
    fn only_successful_writes_notify_once_and_release_the_gate() {
        let bus = ChangeBus::default();
        let (tx, rx) = mpsc::channel();
        let _registration = bus.listen(
            &[TypeId::of::<Products>(), TypeId::of::<Counts>()],
            move || tx.send(()).unwrap(),
        );
        let command = Command::new(
            bus,
            Concurrency::Reject,
            |c| {
                c.mark::<Products>();
                c.mark::<Counts>();
            },
            |result: Result<u32, &str>| result,
        );
        assert_eq!(
            command.execute(Err("rollback")),
            Err(CommandError::Failed("rollback"))
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(command.execute(Ok(42)), Ok(42));
        assert_eq!(rx.try_recv(), Ok(()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn overlapping_calls_obey_the_shared_handle_policy() {
        for policy in [Concurrency::Reject, Concurrency::Parallel] {
            let (started, ready) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            let wait = Mutex::new(wait);
            let timeout = Duration::from_secs(5);
            let command = Arc::new(Command::new(
                ChangeBus::default(),
                policy,
                |_| {},
                move |block| {
                    if block {
                        started.send(()).unwrap();
                        wait.lock().unwrap().recv_timeout(timeout).unwrap();
                    }
                    Ok::<_, ()>(())
                },
            ));
            let other = command.clone();
            let thread = std::thread::spawn(move || other.execute(true));
            ready.recv_timeout(timeout).unwrap();
            let second = command.execute(false);
            release.send(()).unwrap();
            assert_eq!(thread.join().unwrap(), Ok(()));
            assert_eq!(
                second,
                if policy == Concurrency::Reject {
                    Err(CommandError::Busy)
                } else {
                    Ok(())
                }
            );
            assert_eq!(command.execute(false), Ok(()));
        }
    }
}
