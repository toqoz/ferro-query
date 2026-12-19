//! Synchronous write boundary shared by native command handles.
use crate::changes::{ChangeBus, Changes};
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Condvar, Mutex, Weak},
    thread::{self, ThreadId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Concurrency {
    Serial,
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
    lane: LaneSelector<I>,
    write: Box<dyn Fn(I) -> Result<O, E> + Send + Sync>,
    mark: Mark<I>,
}

type LaneSelector<I> = Box<dyn Fn(&I) -> Arc<Lane> + Send + Sync>;
enum Mark<I> {
    All(fn(&mut Changes)),
    Scoped(fn(&mut Changes, &I)),
}

#[derive(Default)]
struct Tickets {
    next: u64,
    serving: u64,
    owner: Option<ThreadId>,
}
#[derive(Default)]
struct Lane {
    tickets: Mutex<Tickets>,
    ready: Condvar,
}

/// Keyed FIFO lanes that several commands can share. Clone to share.
/// A command entering a lane its own thread already holds gets Busy.
pub struct Lanes<K>(Arc<Mutex<HashMap<K, Weak<Lane>>>>);

impl<K> Clone for Lanes<K> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K> Default for Lanes<K> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<K: Hash + Eq> Lanes<K> {
    /// Inactive lanes are released on the next admission.
    fn lane(&self, key: K) -> Arc<Lane> {
        let mut lanes = self.0.lock().unwrap();
        lanes.retain(|_, lane| lane.strong_count() > 0);
        let slot = lanes.entry(key).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let lane = Arc::new(Lane::default());
            *slot = Arc::downgrade(&lane);
            lane
        })
    }
}

struct Permit(Arc<Lane>);
impl Drop for Permit {
    fn drop(&mut self) {
        let mut t = self.0.tickets.lock().unwrap();
        t.serving = t.serving.wrapping_add(1);
        t.owner = None;
        self.0.ready.notify_all();
    }
}
impl Lane {
    fn enter(self: Arc<Self>, policy: Concurrency) -> Option<Permit> {
        let mut t = self.tickets.lock().unwrap();
        let caller = thread::current().id();
        if t.owner == Some(caller) || (policy == Concurrency::Reject && t.next != t.serving) {
            return None;
        }
        let ticket = t.next;
        t.next = t.next.wrapping_add(1);
        while ticket != t.serving {
            t = self.ready.wait(t).unwrap();
        }
        t.owner = Some(caller);
        drop(t);
        Some(Permit(self))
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
            lane: {
                let lane = Arc::new(Lane::default());
                Box::new(move |_| lane.clone())
            },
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
            lane: {
                let lane = Arc::new(Lane::default());
                Box::new(move |_| lane.clone())
            },
            write: Box::new(write),
            mark: Mark::Scoped(mark),
        }
    }

    /// Admit calls through `lanes`: equal keys share one FIFO, also across
    /// every command built on the same `Lanes`. A parallel command ignores lanes.
    pub fn on<K: Hash + Eq + Send + 'static>(
        mut self,
        lanes: &Lanes<K>,
        key: impl Fn(&I) -> K + Send + Sync + 'static,
    ) -> Self {
        let lanes = lanes.clone();
        self.lane = Box::new(move |input| lanes.lane(key(input)));
        self
    }

    pub fn execute(&self, input: I) -> Result<O, CommandError<E>> {
        #[cfg(feature = "tracing")]
        let wait = tracing::debug_span!(target: "whit_query", "command.gate").entered();
        let _permit = match self.policy {
            Concurrency::Parallel => None,
            policy => Some(
                (self.lane)(&input)
                    .enter(policy)
                    .ok_or(CommandError::Busy)?,
            ),
        };
        #[cfg(feature = "tracing")]
        drop(wait);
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

#[test]
fn serial_lanes_block_only_the_same_key_and_release_on_failure() {
    use std::{sync::mpsc, time::Duration};
    let (tx, rx) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = Mutex::new(gate);
    let timeout = Duration::from_secs(4);
    let cmd = Command::new(
        ChangeBus::default(),
        Concurrency::Serial,
        |_| {},
        move |(key, n)| {
            tx.send((key, n)).unwrap();
            if n == 0 {
                gate.lock().unwrap().recv_timeout(timeout).unwrap();
                return Err(());
            }
            Ok(())
        },
    )
    .on(&Lanes::default(), |&(key, _)| key);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| cmd.execute((1, 0)));
        assert_eq!(rx.recv_timeout(timeout).unwrap(), (1, 0));
        let second = scope.spawn(|| cmd.execute((1, 1)));
        assert_eq!(cmd.execute((2, 2)), Ok(()));
        assert_eq!(rx.recv_timeout(timeout).unwrap(), (2, 2));
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Err(CommandError::Failed(())));
        assert_eq!(second.join().unwrap(), Ok(()));
        assert_eq!(rx.recv_timeout(timeout).unwrap(), (1, 1));
    });
}

#[test]
fn commands_on_shared_lanes_queue_by_key_and_reject_nested_entry() {
    use std::{sync::mpsc, time::Duration};
    let timeout = Duration::from_secs(4);
    let lanes = Lanes::<u32>::default();
    let (started, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let save = Command::new(ChangeBus::default(), Concurrency::Serial, |_| {}, {
        move |key: u32| {
            started.send(key).unwrap();
            gate.lock().unwrap().recv_timeout(timeout).unwrap();
            Ok::<_, ()>(key)
        }
    })
    .on(&lanes, |&key| key);
    let autosave = Arc::new(
        Command::new(
            ChangeBus::default(),
            Concurrency::Reject,
            |_| {},
            |key: u32| Ok::<_, ()>(key),
        )
        .on(&lanes, |&key| key),
    );
    let inner = autosave.clone();
    let post = Command::new(
        ChangeBus::default(),
        Concurrency::Serial,
        |_| {},
        move |key| {
            // Entering the lane this thread already holds is Busy, not a deadlock.
            assert_eq!(inner.execute(key), Err(CommandError::Busy));
            Ok::<_, ()>(key)
        },
    )
    .on(&lanes, |&key| key);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| save.execute(1));
        assert_eq!(ready.recv_timeout(timeout).unwrap(), 1);
        assert_eq!(autosave.execute(1), Err(CommandError::Busy));
        assert_eq!(autosave.execute(2), Ok(2));
        let queued = scope.spawn(|| post.execute(1));
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Ok(1));
        assert_eq!(queued.join().unwrap(), Ok(1));
    });
    assert_eq!(autosave.execute(1), Ok(1));
}
