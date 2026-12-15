#![doc = include_str!("../../../README.md")]
//! A single-owner state machine. Dispatch work outside the owner's lock.
//! Each store is an isolation boundary for one account and one result type.
#![forbid(unsafe_code)]

pub mod window;

use std::{
    collections::HashMap,
    hash::Hash,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A collection or one member of that collection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Scope<C, I> {
    All(C),
    One(C, I),
}

impl<C: Eq, I: Eq> Scope<C, I> {
    pub fn overlaps(&self, other: &Self) -> bool {
        use Scope::*;
        match (self, other) {
            (One(a, x), One(b, y)) => a == b && x == y,
            (One(a, _), All(b)) | (All(a), One(b, _)) | (All(a), All(b)) => a == b,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Only delays uncached key switches. Initial loads and refreshes are immediate.
    pub debounce: Duration,
    /// Opt in only for keys whose data can safely be shown interchangeably.
    pub keep_previous: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Observer(u64);

/// Single-use completion token. A worker borrows the key and returns the job.
#[must_use = "return this job to complete, even if the operation fails"]
#[derive(Debug)]
pub struct Job<K> {
    owner: u64,
    key: K,
    generation: u64,
}

impl<K> Job<K> {
    pub fn key(&self) -> &K {
        &self.key
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Waiting,
    Queued,
    Fetching,
    Idle,
}

/// A snapshot always includes the available value. A bridge may skip copying
/// it if the consumer already holds this exact data revision.
#[derive(Debug)]
pub struct Snapshot<V, E> {
    pub value: Option<Arc<V>>,
    pub data_revision: Option<u64>,
    pub previous: bool,
    pub phase: Phase,
    pub error: Option<Arc<E>>,
}

type Data<V> = (u64, Arc<V>);

struct Watch<K, V> {
    key: K,
    options: Options,
    previous: Option<Data<V>>,
    due: Instant,
    dirty: bool,
}

struct Entry<V, E> {
    data: Option<Data<V>>,
    error: Option<Arc<E>>,
    generation: u64,
    running: bool,
    stale: bool,
    last_used: u64,
}

impl<V, E> Entry<V, E> {
    fn new() -> Self {
        Self {
            data: None,
            error: None,
            generation: 0,
            running: false,
            stale: true,
            last_used: 0,
        }
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn unique_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// The host serializes state transitions. Multiple workers may execute jobs
/// concurrently. Work is derived from current demand, never a queue of edits.
pub struct Store<K, V, E> {
    owner: u64,
    entries: HashMap<K, Entry<V, E>>,
    watches: HashMap<Observer, Watch<K, V>>,
    idle_limit: usize,
    paused: bool,
}

impl<K: Clone + Hash + Eq, V: PartialEq, E> Store<K, V, E> {
    /// Limits cached keys in addition to observed and in-flight keys.
    pub fn new(idle_limit: usize) -> Self {
        Self {
            owner: unique_id(),
            entries: HashMap::new(),
            watches: HashMap::new(),
            idle_limit,
            paused: false,
        }
    }

    fn attach(&mut self, key: &K) -> &Entry<V, E> {
        let entry = self.entries.entry(key.clone()).or_insert_with(Entry::new);
        entry.last_used = unique_id();
        entry
    }

    pub fn observe(&mut self, key: K, options: Options, now: Instant) -> Observer {
        let id = Observer(unique_id());
        self.attach(&key);
        self.watches.insert(
            id,
            Watch {
                key,
                options,
                previous: None,
                due: now,
                dirty: true,
            },
        );
        id
    }

    /// Returns false for a detached observer or an unchanged key.
    pub fn switch(&mut self, id: Observer, key: K, now: Instant) -> bool {
        let Some(old) = self.watches.get(&id) else {
            return false;
        };
        if old.key == key {
            return false;
        }
        let options = old.options;
        let previous = if options.keep_previous {
            self.entries[&old.key]
                .data
                .clone()
                .or_else(|| old.previous.clone())
        } else {
            None
        };
        let entry = self.attach(&key);
        let cached = entry.data.is_some();
        let due = if cached || entry.running || entry.error.is_some() {
            now
        } else {
            now.checked_add(options.debounce).unwrap_or(now)
        };
        self.watches.insert(
            id,
            Watch {
                key,
                options,
                previous: if cached { None } else { previous },
                due,
                dirty: true,
            },
        );
        self.prune();
        true
    }

    pub fn unsubscribe(&mut self, id: Observer) {
        self.watches.remove(&id);
        self.prune();
    }

    fn prune(&mut self) {
        // Never evict an outstanding ticket, including invalidated work.
        self.entries.retain(|key, entry| {
            entry.running || entry.data.is_some() || self.watches.values().any(|w| &w.key == key)
        });
        let mut idle: Vec<_> = self
            .entries
            .iter()
            .filter(|(k, e)| !e.running && !self.watches.values().any(|w| &w.key == *k))
            .map(|(k, e)| (e.last_used, k.clone()))
            .collect();
        if idle.len() > self.idle_limit {
            idle.sort_unstable_by_key(|pair| pair.0);
            for (_, key) in idle.drain(..idle.len() - self.idle_limit) {
                self.entries.remove(&key);
            }
        }
    }

    /// Invalidate the union of affected keys once per committed batch.
    /// The read set is derived from each key and can include multiple collections.
    pub fn changed<C: Eq, I: Eq, R: IntoIterator<Item = Scope<C, I>>>(
        &mut self,
        changes: &[Scope<C, I>],
        reads: impl Fn(&K) -> R,
        now: Instant,
    ) {
        if changes.is_empty() {
            return;
        }
        self.invalidate(
            |key| {
                reads(key)
                    .into_iter()
                    .any(|read| changes.iter().any(|c| read.overlaps(c)))
            },
            now,
        );
    }

    /// Call once after commit. Match all reads affected by the batch.
    pub fn invalidate(&mut self, mut affected: impl FnMut(&K) -> bool, now: Instant) {
        for (key, e) in &mut self.entries {
            if !affected(key) {
                continue;
            }
            e.generation += 1;
            e.stale = true;
            for w in self.watches.values_mut().filter(|w| &w.key == key) {
                w.due = now;
                w.dirty = true;
            }
        }
    }

    /// Pause admission of new work. Running jobs still need completion.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    fn pending(&self) -> impl Iterator<Item = &Watch<K, V>> {
        self.watches.values().filter(|w| {
            let e = &self.entries[&w.key];
            !self.paused && e.stale && !e.running
        })
    }

    /// Arm one host timer for this deadline, recomputing after state changes.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending().map(|w| w.due).min()
    }

    /// Prefer a missing result over refreshing an existing value.
    pub fn take_ready(&mut self, now: Instant) -> Option<Job<K>> {
        let key = self
            .pending()
            .filter(|w| w.due <= now)
            .min_by_key(|w| {
                (
                    self.entries[&w.key].data.is_some(),
                    w.due,
                    self.entries[&w.key].last_used,
                )
            })?
            .key
            .clone();
        let e = self.entries.get_mut(&key).unwrap();
        e.running = true;
        for w in self.watches.values_mut().filter(|w| w.key == key) {
            w.dirty = true;
        }
        Some(Job {
            owner: self.owner,
            key,
            generation: e.generation,
        })
    }

    /// Return false if invalidation overtook this request. A new job becomes
    /// eligible only if there is still demand for its key.
    pub fn complete(&mut self, job: Job<K>, result: Result<V, E>) -> bool {
        assert_eq!(self.owner, job.owner, "job returned to a different store");
        let e = self.entries.get_mut(&job.key).unwrap();
        e.running = false;
        let current = e.generation == job.generation;
        if current {
            e.stale = false;
            match result {
                Ok(value) => {
                    e.error = None;
                    if e.data.as_ref().is_none_or(|(_, old)| **old != value) {
                        e.data = Some((unique_id(), Arc::new(value)));
                    }
                }
                Err(error) => e.error = Some(Arc::new(error)),
            }
        }
        for w in self.watches.values_mut().filter(|w| w.key == job.key) {
            w.dirty = true;
            if e.data.is_some() {
                w.previous = None;
            }
        }
        self.prune();
        current
    }

    /// Coalesced wakeups. Fetch a fresh snapshot by ID when handled.
    pub fn take_changed(&mut self) -> Vec<Observer> {
        self.watches
            .iter_mut()
            .filter_map(|(id, w)| std::mem::take(&mut w.dirty).then_some(*id))
            .collect()
    }

    pub fn snapshot(&self, id: Observer, now: Instant) -> Option<Snapshot<V, E>> {
        let w = self.watches.get(&id)?;
        let e = &self.entries[&w.key];
        let data = e.data.as_ref().or(w.previous.as_ref());
        let phase = if e.running {
            Phase::Fetching
        } else if !e.stale {
            Phase::Idle
        } else if w.due > now {
            Phase::Waiting
        } else {
            Phase::Queued
        };
        Some(Snapshot {
            value: data.map(|(_, v)| v.clone()),
            data_revision: data.map(|(rev, _)| *rev),
            previous: e.data.is_none() && w.previous.is_some(),
            phase,
            error: e.error.clone(),
        })
    }
}

impl Observer {
    /// Opaque process-local identity for routing coalesced notifications.
    pub fn token(self) -> u64 {
        self.0
    }
}

/// A transport decision relative to the consumer's last applied revision.
#[derive(Debug, PartialEq, Eq)]
pub enum Payload<'a, V> {
    Missing,
    Unchanged,
    Updated(&'a V),
}

impl<V, E> Snapshot<V, E> {
    /// Pass None when there is no local copy, including after a view is rebuilt.
    pub fn payload(&self, applied: Option<u64>) -> Payload<'_, V> {
        match self.value.as_deref() {
            None => Payload::Missing,
            Some(_) if applied.is_some() && self.data_revision == applied => Payload::Unchanged,
            Some(value) => Payload::Updated(value),
        }
    }
}
