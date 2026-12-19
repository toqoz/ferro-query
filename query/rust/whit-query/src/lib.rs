#![doc = include_str!(concat!("../", env!("CARGO_PKG_README")))]
//! A single-owner state machine. Dispatch work outside the owner's lock.
//! Each store is an isolation boundary for one account and one result type.
#![forbid(unsafe_code)]

pub mod changes;
pub mod command;
pub mod forward;
pub mod paging;
pub mod scheduler;
pub mod window;

/// Support for generated code. Not a public API.
#[doc(hidden)]
pub mod __private {
    #[cfg(feature = "tracing")]
    struct Run {
        span: tracing::span::EnteredSpan,
        outcome: &'static str,
    }

    #[cfg(feature = "tracing")]
    impl Drop for Run {
        fn drop(&mut self) {
            self.span.record("outcome", self.outcome);
            if matches!(self.outcome, "failed" | "panicked") {
                self.span.record("otel.status_code", "ERROR");
            }
        }
    }

    #[inline]
    pub fn command<T, E>(
        _operation: &'static str,
        work: impl FnOnce() -> Result<T, super::command::CommandError<E>>,
    ) -> Result<T, super::command::CommandError<E>> {
        #[cfg(feature = "tracing")]
        let mut run = Run {
            outcome: "panicked",
            span: tracing::info_span!(
                target: "whit_query", "query.run", operation = _operation,
                otel.status_code = tracing::field::Empty, outcome = tracing::field::Empty
            )
            .entered(),
        };
        let result = work();
        #[cfg(feature = "tracing")]
        {
            use super::command::CommandError;
            run.outcome = match &result {
                Ok(_) => "ok",
                Err(CommandError::Busy) => "busy",
                Err(CommandError::Failed(_)) => "failed",
            };
        }
        result
    }

    pub struct Completion {
        pub(crate) current: bool,
        #[cfg(feature = "tracing")]
        pub(crate) outcome: &'static str,
        #[cfg(feature = "tracing")]
        pub(crate) publication: &'static str,
    }

    pub fn read<K, T, E>(
        _name: &'static str,
        job: super::Job<K>,
        reader: impl FnOnce(&K) -> Result<T, E>,
        _count: impl FnOnce(&T) -> Option<usize>,
        finish: impl FnOnce(super::Job<K>, Result<T, E>) -> Completion,
        panicked: impl FnOnce(super::Job<K>),
    ) {
        #[cfg(feature = "tracing")]
        let mut run = Run {
            outcome: "panicked",
            span: tracing::info_span!(target: "whit_query", "query.run",
                operation = _name, demand = job.demand, otel.status_code = tracing::field::Empty, outcome = tracing::field::Empty,
                publication = tracing::field::Empty, items = tracing::field::Empty
            )
            .entered(),
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader(job.key()))) {
            Ok(result) => {
                #[cfg(feature = "tracing")]
                let items = result.as_ref().ok().and_then(_count);
                let _report = finish(job, result);
                #[cfg(feature = "tracing")]
                {
                    run.outcome = _report.outcome;
                    run.span.record("publication", _report.publication);
                    if let Some(n) = items {
                        run.span.record("items", n);
                    }
                }
            }
            Err(_) => panicked(job),
        }
    }

    pub fn observe<K: Clone + std::hash::Hash + Eq, V: PartialEq, E>(
        _name: &'static str,
        store: &std::sync::Mutex<super::Store<K, V, E>>,
        key: K,
        options: super::Options,
    ) -> super::Observer {
        let mut inner = store.lock().unwrap();
        #[cfg(feature = "tracing")]
        let cache = match inner.entries.get(&key) {
            Some(e) if e.data.is_some() && !e.stale => "hit",
            Some(e) if e.data.is_some() => "stale",
            Some(e) if e.running.is_some() => "in_flight",
            _ => "miss",
        };
        let id = inner.observe(key, options, std::time::Instant::now());
        drop(inner);
        #[cfg(feature = "tracing")]
        tracing::debug!(target: "whit_query", operation = _name, cache, "query.observe");
        id
    }

    pub fn changed(_name: &'static str, _count: usize) {
        #[cfg(feature = "tracing")]
        if _count != 0 {
            tracing::debug!(target: "whit_query", operation = _name, observers = _count, "query.take_changed");
        }
    }

    #[cfg(feature = "position")]
    pub use serde_json;
}

use std::{
    collections::{HashMap, HashSet, VecDeque},
    hash::Hash,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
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
    #[cfg(feature = "tracing")]
    demand: &'static str,
    owner: u64,
    started: Instant,
    key: K,
    generation: u64,
    cancellation: Arc<AtomicBool>,
}

impl<K> Job<K> {
    pub fn key(&self) -> &K {
        &self.key
    }

    /// The store sets this flag when demand disappears or data is discarded.
    /// A worker may poll it with Acquire ordering. Always complete the job,
    /// including when the underlying operation stops early with an error.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.cancellation.clone()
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
    pub reader_panicked: bool,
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
    running: Option<Arc<AtomicBool>>,
    panicked: bool,
    barrier: u64,
    stale: bool,
    // Turn when shared demand began waiting. None when unobserved.
    waiting_since: Option<u64>,
    last_used: u64,
}

impl<V, E> Entry<V, E> {
    fn new() -> Self {
        Self {
            data: None,
            error: None,
            generation: 0,
            running: None,
            panicked: false,
            barrier: 0,
            stale: true,
            waiting_since: None,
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
    speculative: VecDeque<(K, Instant)>,
    idle_limit: usize,
    turn: u64,
    paused: bool,
    pub last_read: Option<Duration>,
}

impl<K: Clone + Hash + Eq, V: PartialEq, E> Store<K, V, E> {
    /// Limits cached keys in addition to observed and in-flight keys.
    pub fn new(idle_limit: usize) -> Self {
        Self {
            owner: unique_id(),
            entries: HashMap::new(),
            watches: HashMap::new(),
            speculative: VecDeque::new(),
            idle_limit,
            turn: 0,
            paused: false,
            last_read: None,
        }
    }

    /// Request a one-shot read after all ready foreground work. The idle
    /// cache capacity also bounds queued speculation. Zero disables prefetch.
    pub fn prefetch(&mut self, key: K, now: Instant) -> bool {
        if self.idle_limit == 0
            || self
                .entries
                .get(&key)
                .is_some_and(|e| e.running.is_some() || !e.stale)
            || self.watches.values().any(|w| w.key == key)
            || self.speculative.iter().any(|(k, _)| *k == key)
        {
            return false;
        }
        if self.speculative.len() == self.idle_limit {
            self.speculative.pop_front();
        }
        self.speculative.push_back((key, now));
        true
    }

    /// Remove a queued hint or signal an in-flight speculative read.
    /// Once an observer attaches, the work belongs to visible demand.
    pub fn cancel_prefetch(&mut self, key: &K) -> bool {
        self.remove_hint(key) || self.cancel_if_unobserved(key)
    }

    fn cancel_if_unobserved(&self, key: &K) -> bool {
        let Some(flag) = self.entries.get(key).and_then(|e| e.running.as_ref()) else {
            return false;
        };
        !self.watches.values().any(|w| &w.key == key) && !flag.swap(true, Ordering::Release)
    }

    fn remove_hint(&mut self, key: &K) -> bool {
        let Some(index) = self.speculative.iter().position(|(k, _)| k == key) else {
            return false;
        };
        self.speculative.remove(index);
        true
    }

    fn attach(&mut self, key: &K) -> &Entry<V, E> {
        self.remove_hint(key);
        let entry = self.entries.entry(key.clone()).or_insert_with(Entry::new);
        entry.waiting_since.get_or_insert(self.turn);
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
        let due = if cached || entry.running.is_some() || entry.error.is_some() {
            now
        } else {
            now.checked_add(options.debounce).unwrap_or(now)
        };
        let old = self
            .watches
            .insert(
                id,
                Watch {
                    key,
                    options,
                    previous: if cached { None } else { previous },
                    due,
                    dirty: true,
                },
            )
            .unwrap();
        self.cancel_if_unobserved(&old.key);
        self.prune();
        true
    }

    /// Current subscriptions, excluding cached and speculative work.
    pub fn observer_count(&self) -> usize {
        self.watches.len()
    }

    pub fn unsubscribe(&mut self, id: Observer) {
        if let Some(old) = self.watches.remove(&id) {
            self.cancel_if_unobserved(&old.key);
            self.prune();
        }
    }

    fn prune(&mut self) {
        // Never evict an outstanding ticket, including invalidated work.
        let active: HashSet<_> = self.watches.values().map(|w| &w.key).collect();
        let mut idle = Vec::new();
        self.entries.retain(|key, entry| {
            if active.contains(key) {
                return true;
            }
            entry.waiting_since = None;
            if entry.running.is_some() {
                return true;
            }
            if entry.data.is_none() || self.idle_limit == 0 {
                return false;
            }
            idle.push(entry.last_used);
            true
        });
        // last_used is unique. Find the cutoff without sorting or cloning keys.
        if idle.len() > self.idle_limit {
            let excess = idle.len() - self.idle_limit;
            let cutoff = *idle.select_nth_unstable(excess).1;
            self.entries.retain(|key, e| {
                e.running.is_some() || e.last_used >= cutoff || active.contains(key)
            });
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
            // Start a wait on the first write. Later writes keep its place.
            if !e.stale {
                e.waiting_since = e.waiting_since.map(|_| self.turn);
            }
            e.stale = true;
            for w in self.watches.values_mut().filter(|w| &w.key == key) {
                w.due = now;
                w.dirty = true;
            }
        }
    }

    /// Discard all values and fence off in-flight results. Use a new store
    /// for a different account. Ordinary invalidation preserves visible data.
    pub fn discard(&mut self, now: Instant) {
        self.invalidate(|_| true, now);
        self.speculative.clear();
        for e in self.entries.values_mut() {
            if let Some(flag) = &e.running {
                flag.store(true, Ordering::Release);
            }
            e.barrier = e.generation;
            e.data = None;
            e.error = None;
            e.panicked = false;
        }
        for w in self.watches.values_mut() {
            w.previous = None;
        }
        self.prune();
    }

    /// Pause admission of new work. Running jobs still need completion.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    fn pending(&self) -> impl Iterator<Item = &Watch<K, V>> {
        self.watches.values().filter(|w| {
            let e = &self.entries[&w.key];
            e.stale && e.running.is_none()
        })
    }

    /// Arm one host timer for this deadline, recomputing after state changes.
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.paused {
            return None;
        }
        self.pending()
            .map(|w| w.due)
            .chain(self.speculative.front().map(|(_, t)| *t))
            .min()
    }

    pub fn ready_priority(&self, now: Instant) -> Option<scheduler::Priority> {
        use scheduler::Priority::*;
        if self.paused {
            return None;
        }
        let mut result = self
            .speculative
            .front()
            .filter(|(_, t)| *t <= now)
            .map(|_| Prefetch);
        for w in self.pending().filter(|w| w.due <= now) {
            if self.entries[&w.key].data.is_none() {
                return Some(Input);
            }
            result = Some(Refresh);
        }
        result
    }

    /// Priority order is missing results, visible refreshes, then speculation.
    pub fn take_ready(&mut self, now: Instant) -> Option<Job<K>> {
        if self.paused {
            return None;
        }
        let visible = self
            .pending()
            .filter(|w| w.due <= now)
            .min_by_key(|w| {
                let e = &self.entries[&w.key];
                (e.data.is_some(), e.waiting_since, w.due, e.last_used)
            })
            .map(|w| w.key.clone());
        #[cfg(feature = "tracing")]
        let prefetch = visible.is_none();
        let key = match visible {
            Some(key) => key,
            None => {
                let (_, due) = self.speculative.front()?;
                if *due > now {
                    return None;
                }
                let (key, _) = self.speculative.pop_front()?;
                self.entries
                    .entry(key.clone())
                    .or_insert_with(Entry::new)
                    .last_used = unique_id();
                key
            }
        };
        let e = self.entries.get_mut(&key).unwrap();
        let cancellation = Arc::new(AtomicBool::new(false));
        e.running = Some(cancellation.clone());
        e.panicked = false;
        // Separate current waiters from new demand before another worker starts.
        self.turn += 1;
        for w in self.watches.values_mut().filter(|w| w.key == key) {
            w.dirty = true;
        }
        Some(Job {
            #[cfg(feature = "tracing")]
            demand: if prefetch {
                "prefetch"
            } else if e.data.is_some() {
                "refresh"
            } else {
                "input"
            },
            owner: self.owner,
            started: now,
            key,
            generation: e.generation,
            cancellation,
        })
    }

    /// Return false if invalidation overtook this request or a cancelled read
    /// failed. A new job becomes eligible only if there is demand for its key.
    pub fn complete(&mut self, job: Job<K>, result: Result<V, E>) -> bool {
        self.complete_at(job, result, Instant::now())
    }

    pub fn complete_at(&mut self, job: Job<K>, result: Result<V, E>, now: Instant) -> bool {
        self.finish(job, Some(result), now).current
    }

    #[doc(hidden)]
    pub fn complete_report(&mut self, job: Job<K>, result: Result<V, E>) -> __private::Completion {
        self.finish(job, Some(result), Instant::now())
    }

    /// A failed worker releases its slot without scheduling a tight retry loop.
    pub fn reader_panicked(&mut self, job: Job<K>) {
        self.finish(job, None, Instant::now());
    }

    fn finish(
        &mut self,
        job: Job<K>,
        result: Option<Result<V, E>>,
        now: Instant,
    ) -> __private::Completion {
        assert_eq!(self.owner, job.owner, "job returned to a different store");
        self.last_read = Some(now.saturating_duration_since(job.started));
        let e = self.entries.get_mut(&job.key).unwrap();
        e.running = None;
        // A read can only rejoin the queue now. Keys that became ready
        // during I/O must also get a turn before this key runs again.
        self.turn += 1;
        e.waiting_since = e.waiting_since.map(|_| self.turn);
        // An operation that ignored the signal can still populate the cache.
        // Never expose its cancellation error to a returning observer.
        let cancelled_error =
            result.as_ref().is_some_and(Result::is_err) && job.cancellation.load(Ordering::Acquire);
        let current = e.generation == job.generation && !cancelled_error;
        // One read per key is in flight. A soft invalidation can race every
        // read indefinitely. Publish a successful sample and keep demand live.
        let sample = job.generation >= e.barrier
            && result.as_ref().is_some_and(Result::is_ok)
            && self.watches.values().any(|w| w.key == job.key);
        #[cfg(feature = "tracing")]
        let outcome = match &result {
            None => "panicked",
            Some(Ok(_)) => "ok",
            Some(Err(_)) if cancelled_error => "cancelled",
            Some(Err(_)) => "failed",
        };
        #[cfg(feature = "tracing")]
        let previous = e.data.as_ref().map(|v| v.0);
        if current || sample {
            e.stale = !current;
            match result {
                Some(Ok(value)) => {
                    e.error = None;
                    if e.data.as_ref().is_none_or(|(_, old)| **old != value) {
                        e.data = Some((unique_id(), Arc::new(value)));
                    }
                }
                Some(Err(error)) => e.error = Some(Arc::new(error)),
                None => {
                    e.panicked = true;
                    e.error = None;
                }
            }
        }
        for w in self.watches.values_mut().filter(|w| w.key == job.key) {
            w.dirty = true;
            if e.data.is_some() {
                w.previous = None;
            }
        }
        #[cfg(feature = "tracing")]
        let publication = if !current && !sample {
            "discarded"
        } else if outcome != "ok" {
            "error"
        } else if previous == e.data.as_ref().map(|v| v.0) {
            "unchanged"
        } else if current {
            "updated"
        } else {
            "sample"
        };
        self.prune();
        __private::Completion {
            current,
            #[cfg(feature = "tracing")]
            outcome,
            #[cfg(feature = "tracing")]
            publication,
        }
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
        let phase = if e.running.is_some() {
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
            reader_panicked: e.panicked,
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
