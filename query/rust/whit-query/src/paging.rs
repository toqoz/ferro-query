//! Bidirectional paging for sources with a stable total order and seek support.
//! Each worker reads one contiguous window from one consistent source snapshot.
use crate::{
    Job, Observer, Options, Snapshot, Store,
    window::{Seek, Window},
};
use std::{collections::HashMap, hash::Hash, num::NonZeroUsize, ops::Range, time::Instant};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Request<F, K> {
    pub filter: F,
    /// None means follow the start of the list, including new insertions.
    pub anchor: Option<K>,
    pub limit: NonZeroUsize,
}

impl<F, K: Clone> Request<F, K> {
    /// Read the head from a forward iterator or seek to an arbitrary cursor.
    /// The first iterator runs backwards from strictly before the anchor.
    /// The second starts at the anchor, or at the head for an initial read.
    pub fn collect<T>(
        &self,
        before: impl IntoIterator<Item = T>,
        from: impl IntoIterator<Item = T>,
    ) -> Window<T> {
        let seek = Seek {
            anchor: self.anchor.clone(),
            limit: self.limit,
        };
        if self.anchor.is_some() {
            seek.collect(before, from)
        } else {
            seek.collect(std::iter::empty(), from)
        }
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Viewport {
    /// Mismatched revision, invalid range, or detached view.
    Ignored,
    /// Recorded the current position without scheduling a new window.
    Recorded,
    /// Switched to a new request. A cached window may already be available.
    Shifted,
}

/// Malformed responses never replace the last valid window.
#[derive(Debug, PartialEq, Eq)]
pub enum PageError<E> {
    Source(E),
    OverLimit,
    InvalidAnchor,
    Unordered,
}

struct Position<F, K> {
    filter: F,
    anchor: Option<K>,
}

/// Each observer tracks its own visible row. Matching requests share work.
/// Use one instance per account, source, and ordering.
pub struct Pager<F, K, T, E> {
    store: Store<Request<F, K>, Window<T>, PageError<E>>,
    positions: HashMap<Observer, Position<F, K>>,
    limit: NonZeroUsize,
    margin: usize,
    cursor: fn(&T) -> K,
    edge_waits: u64,
    last_edge: HashMap<Observer, u64>,
}

impl<F: Clone + Eq + Hash, K: Clone + Ord + Hash, T: PartialEq, E> Pager<F, K, T, E> {
    /// Leave headroom on both sides for the visible rows. A typical window
    /// holds 250 rows and starts shifting 15 rows from an edge.
    pub fn new(limit: NonZeroUsize, margin: usize, idle_limit: usize, cursor: fn(&T) -> K) -> Self {
        assert!(
            limit.get() >= 3 && margin < limit.get().div_ceil(2) - 1,
            "margin must leave space on both sides"
        );
        Self {
            store: Store::new(idle_limit),
            positions: HashMap::new(),
            limit,
            margin,
            cursor,
            edge_waits: 0,
            last_edge: HashMap::new(),
        }
    }

    pub fn observe(&mut self, filter: F, anchor: Option<K>, now: Instant) -> Observer {
        let id = self.store.observe(
            Request {
                filter: filter.clone(),
                anchor: anchor.clone(),
                limit: self.limit,
            },
            Options {
                keep_previous: true,
                ..Default::default()
            },
            now,
        );
        self.positions.insert(id, Position { filter, anchor });
        id
    }

    /// Retain the last window for display only. Pass Options::default()
    /// to set_filter_with to clear it immediately.
    pub fn set_filter(&mut self, id: Observer, filter: F, now: Instant) -> bool {
        self.set_filter_with(
            id,
            filter,
            Options {
                keep_previous: true,
                ..Options::default()
            },
            now,
        )
    }

    pub fn set_filter_with(
        &mut self,
        id: Observer,
        filter: F,
        options: Options,
        now: Instant,
    ) -> bool {
        let Some(position) = self.positions.get_mut(&id) else {
            return false;
        };
        if position.filter == filter {
            return false;
        }
        position.filter = filter.clone();
        position.anchor = None;
        self.store.watches.get_mut(&id).unwrap().options.debounce = options.debounce;
        let changed = self.store.switch(
            id,
            Request {
                filter,
                anchor: None,
                limit: self.limit,
            },
            now,
        );
        if let Some(watch) = self.store.watches.get_mut(&id) {
            watch.options.debounce = Default::default();
            if !options.keep_previous {
                watch.previous = None;
            }
        }
        changed
    }

    /// Report a nonempty, half-open range in the last delivered snapshot.
    /// Never use indices from a different revision or from a placeholder.
    pub fn visible(
        &mut self,
        id: Observer,
        revision: u64,
        range: Range<usize>,
        now: Instant,
    ) -> Viewport {
        // Reported on the scroll path. Borrow the data without cloning an Arc.
        let Some(watch) = self.store.watches.get(&id) else {
            return Viewport::Ignored;
        };
        let entry = &self.store.entries[&watch.key];
        let Some((current, window)) = entry.data.as_ref().or(watch.previous.as_ref()) else {
            return Viewport::Ignored;
        };
        if *current != revision {
            return Viewport::Ignored;
        }
        let len = window.items.len();
        if range.is_empty() || range.end > len {
            return Viewport::Ignored;
        }
        let at_edge =
            (range.start == 0 && window.has_before) || (range.end == len && window.has_after);
        if entry.data.is_none() {
            if at_edge && entry.error.is_none() {
                self.record_edge(id, revision);
            }
            return Viewport::Ignored;
        }
        let position = self.positions.get_mut(&id).unwrap();
        position.anchor = if range.start == 0 && !window.has_before {
            None
        } else {
            Some((self.cursor)(&window.items[range.start]))
        };
        let near_start = window.has_before && range.start <= self.margin;
        let near_end = window.has_after && len - range.end <= self.margin;
        if near_start || near_end {
            // Recenter around the visible midpoint. Retain the leading row
            // separately as the anchor for invalidations.
            let middle = range.start + range.len() / 2;
            let key = Request {
                filter: position.filter.clone(),
                anchor: Some((self.cursor)(&window.items[middle])),
                limit: self.limit,
            };
            if self.store.switch(id, key, now) {
                if at_edge && self.store.snapshot(id, now).is_some_and(|s| s.previous) {
                    self.record_edge(id, revision);
                }
                return Viewport::Shifted;
            }
        }
        Viewport::Recorded
    }

    pub fn discard(&mut self, now: Instant) {
        self.store.discard(now);
    }

    /// Refresh all windows after a source change. Unobserved windows become
    /// stale without being fetched. Preserve the original fetch key for stable windows.
    pub fn refresh(&mut self, now: Instant) {
        self.store.invalidate(|_| true, now);
        for (&id, p) in &self.positions {
            let w = &self.store.watches[&id];
            // A pending shift has no committed window to revalidate.
            if self.store.entries[&w.key].data.is_some() || w.previous.is_none() {
                continue;
            }
            let key = Request {
                filter: p.filter.clone(),
                anchor: p.anchor.clone(),
                limit: self.limit,
            };
            self.store.switch(id, key, now);
        }
    }

    pub fn ready_priority(&self, now: Instant) -> Option<crate::scheduler::Priority> {
        self.store.ready_priority(now)
    }
    pub fn reader_panicked(&mut self, job: Job<Request<F, K>>) {
        self.store.reader_panicked(job);
    }
    pub fn last_read(&self) -> Option<std::time::Duration> {
        self.store.last_read
    }
    pub fn take_ready(&mut self, now: Instant) -> Option<Job<Request<F, K>>> {
        self.store.take_ready(now)
    }
    pub fn complete(&mut self, job: Job<Request<F, K>>, result: Result<Window<T>, E>) -> bool {
        self.complete_report(job, result).current
    }

    #[doc(hidden)]
    pub fn complete_report(
        &mut self,
        job: Job<Request<F, K>>,
        result: Result<Window<T>, E>,
    ) -> crate::__private::Completion {
        let checked = result.map_err(PageError::Source).and_then(|window| {
            let rows = &window.items;
            if rows.len() > self.limit.get() {
                return Err(PageError::OverLimit);
            }
            if rows
                .windows(2)
                .any(|pair| (self.cursor)(&pair[0]) >= (self.cursor)(&pair[1]))
            {
                return Err(PageError::Unordered);
            }
            let expected = rows.len().checked_sub(1).map(|last| {
                job.key().anchor.as_ref().map_or(0, |key| {
                    rows.partition_point(|row| (self.cursor)(row) < *key)
                        .min(last)
                })
            });
            if window.anchor_index != expected
                || (job.key().anchor.is_none() && window.has_before)
                || (rows.is_empty() && (window.has_before || window.has_after))
            {
                return Err(PageError::InvalidAnchor);
            }
            Ok(window)
        });
        // A large edit can move a visible row outside the old window.
        // Re-seek only the affected observers and keep their prior display.
        let mut displaced = Vec::new();
        if let Ok(ref window) = checked {
            let key = job.key();
            let entry = &self.store.entries[key];
            if entry.data.is_some() && entry.generation == job.generation {
                for (&id, w) in &self.store.watches {
                    if w.key != *key {
                        continue;
                    }
                    let target = &self.positions[&id].anchor;
                    let outside = match target {
                        None => window.has_before,
                        Some(k) => {
                            window
                                .items
                                .first()
                                .is_some_and(|r| window.has_before && (self.cursor)(r) > *k)
                                || window
                                    .items
                                    .last()
                                    .is_some_and(|r| window.has_after && (self.cursor)(r) < *k)
                        }
                    };
                    if outside && *target != key.anchor {
                        let mut request = key.clone();
                        request.anchor = target.clone();
                        displaced.push((id, request, entry.data.clone()));
                    }
                }
            }
        }
        let ready_at = job.started;
        let report = self.store.complete_report(job, checked);
        for (id, request, previous) in displaced {
            self.store.switch(id, request, ready_at);
            let w = self.store.watches.get_mut(&id).unwrap();
            if w.previous.is_some() {
                w.previous = previous;
            }
        }
        report
    }

    /// Point into the shared window without changing its cache identity.
    pub fn restoration_index(&self, id: Observer, window: &Window<T>) -> Option<usize> {
        let last = window.items.len().checked_sub(1)?;
        Some(self.positions.get(&id)?.anchor.as_ref().map_or(0, |k| {
            window
                .items
                .partition_point(|r| (self.cursor)(r) < *k)
                .min(last)
        }))
    }
    /// Capture the cursor of a displayed row, not the midpoint fetch anchor.
    /// Only a settled, current window may be persisted. In particular an old
    /// range delivered after a filter switch cannot be associated with the new filter.
    pub fn position_at(
        &self,
        id: Observer,
        revision: u64,
        index: usize,
        now: Instant,
    ) -> Option<(F, K)> {
        let snapshot = self.snapshot(id, now)?;
        if snapshot.previous
            || snapshot.data_revision != Some(revision)
            || snapshot.phase != crate::Phase::Idle
            || snapshot.error.is_some()
            || snapshot.reader_panicked
        {
            return None;
        }
        let row = snapshot.value.as_ref()?.items.get(index)?;
        Some((self.positions.get(&id)?.filter.clone(), (self.cursor)(row)))
    }

    /// A deleted anchor may resolve to its successor (or the last row).
    /// Do not apply the old row's pixel offset to that replacement.
    pub fn anchor_exact(&self, id: Observer, window: &Window<T>) -> bool {
        self.positions
            .get(&id)
            .and_then(|p| p.anchor.as_ref())
            .is_some_and(|anchor| {
                self.restoration_index(id, window)
                    .is_some_and(|i| (self.cursor)(&window.items[i]) == *anchor)
            })
    }

    pub fn snapshot(
        &self,
        id: Observer,
        now: Instant,
    ) -> Option<Snapshot<Window<T>, PageError<E>>> {
        self.store.snapshot(id, now)
    }
    pub fn next_deadline(&self) -> Option<Instant> {
        self.store.next_deadline()
    }
    pub fn take_changed(&mut self) -> Vec<Observer> {
        self.store.take_changed()
    }
    pub fn set_paused(&mut self, paused: bool) {
        self.store.set_paused(paused)
    }
    pub fn observer_count(&self) -> usize {
        self.store.observer_count()
    }

    fn record_edge(&mut self, id: Observer, revision: u64) {
        if self.last_edge.insert(id, revision) != Some(revision) {
            self.edge_waits = self.edge_waits.saturating_add(1);
        }
    }

    /// Distinct observer/revision pairs that reached a nonterminal boundary
    /// while the next window was unavailable. This measures demand, not frames.
    pub fn edge_waits(&self) -> u64 {
        self.edge_waits
    }

    pub fn unsubscribe(&mut self, id: Observer) {
        self.last_edge.remove(&id);
        self.positions.remove(&id);
        self.store.unsubscribe(id);
    }
}
