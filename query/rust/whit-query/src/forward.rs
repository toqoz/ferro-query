//! Forward-only continuation tokens. A refresh always starts a new chain.
use crate::{
    Job, Observer, Options, Snapshot, Store,
    paging::{PageError, Request, Viewport},
    window::Window,
};
use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    num::NonZeroUsize,
    ops::Range,
    sync::Arc,
    time::Instant,
};

#[derive(Debug, PartialEq, Eq)]
pub struct ForwardPage<T, K> {
    pub items: Vec<T>,
    pub next: Option<K>,
}

struct Chain<T, K> {
    pages: VecDeque<Arc<ForwardPage<T, K>>>,
    window: Option<Arc<Window<T>>>,
    revision: Option<u64>,
    pending: bool,
    restart: bool,
    counted: bool,
}

impl<T, K> Chain<T, K> {
    fn empty() -> Self {
        Self {
            pages: VecDeque::new(),
            window: None,
            revision: None,
            pending: true,
            restart: true,
            counted: false,
        }
    }
}

type Pages<F, K, T, E> = Store<Request<F, K>, ForwardPage<T, K>, PageError<E>>;

/// Each observer owns its bounded history. Concurrent reads of one token share a job.
pub struct ForwardPager<F, K, T, E> {
    store: Pages<F, K, T, E>,
    chains: HashMap<Observer, Chain<T, K>>,
    limit: NonZeroUsize,
    margin: usize,
    retention: usize,
    waits: u64,
}

impl<F: Clone + Eq + Hash, K: Clone + Eq + Hash, T: Clone + PartialEq, E> ForwardPager<F, K, T, E> {
    pub fn new(limit: NonZeroUsize, margin: usize, idle_limit: usize, retention: usize) -> Self {
        assert!(retention >= 2 && margin < limit.get());
        Self {
            store: Store::new(idle_limit),
            chains: HashMap::new(),
            limit,
            margin,
            retention,
            waits: 0,
        }
    }

    pub fn observe(&mut self, filter: F, anchor: Option<K>, now: Instant) -> Observer {
        let id = self.store.observe(
            Request {
                filter,
                anchor,
                limit: self.limit,
            },
            Options::default(),
            now,
        );
        self.chains.insert(id, Chain::empty());
        self.accept(id, false);
        id
    }

    // Append once per request, including a fresh cache hit on switch.
    fn accept(&mut self, id: Observer, provisional: bool) {
        let chain = self.chains.get_mut(&id).unwrap();
        let entry = &self.store.entries[&self.store.watches[&id].key];
        if !chain.pending
            || (entry.stale && !provisional)
            || entry.error.is_some()
            || entry.panicked
        {
            return;
        }
        let Some((_, page)) = &entry.data else {
            return;
        };
        if chain.restart {
            chain.pages.clear();
        }
        chain.pending = false;
        chain.restart = false;
        chain.counted = false;
        chain.pages.push_back(page.clone());
        if chain.pages.len() > self.retention {
            chain.pages.pop_front();
        }
        let items: Vec<_> = chain
            .pages
            .iter()
            .flat_map(|p| p.items.iter().cloned())
            .collect();
        let window = Window {
            anchor_index: (!items.is_empty()).then_some(0),
            items,
            has_before: false,
            has_after: page.next.is_some(),
        };
        if chain.window.as_deref() != Some(&window) {
            chain.window = Some(Arc::new(window));
            chain.revision = Some(crate::unique_id());
        }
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
        if self
            .store
            .watches
            .get(&id)
            .is_none_or(|w| w.key.filter == filter)
        {
            return false;
        }
        let chain = self.chains.get_mut(&id).unwrap();
        if options.keep_previous {
            chain.restart = true;
            chain.pending = true;
        } else {
            *chain = Chain::empty();
        }
        self.store.watches.get_mut(&id).unwrap().options.debounce = options.debounce;
        self.store.switch(
            id,
            Request {
                filter,
                anchor: None,
                limit: self.limit,
            },
            now,
        );
        self.store.watches.get_mut(&id).unwrap().options.debounce = Default::default();
        self.accept(id, false);
        true
    }

    pub fn visible(
        &mut self,
        id: Observer,
        revision: u64,
        range: Range<usize>,
        now: Instant,
    ) -> Viewport {
        let Some(chain) = self.chains.get_mut(&id) else {
            return Viewport::Ignored;
        };
        let Some(window) = &chain.window else {
            return Viewport::Ignored;
        };
        let len = window.items.len();
        if chain.revision != Some(revision) || range.is_empty() || range.end > len {
            return Viewport::Ignored;
        }
        if chain.pending && chain.restart {
            return Viewport::Ignored;
        }
        if !window.has_after || len - range.end > self.margin {
            return Viewport::Recorded;
        }
        let watch = &self.store.watches[&id];
        if chain.pending {
            if !chain.restart
                && range.end == len
                && !chain.counted
                && self.store.entries[&watch.key].error.is_none()
            {
                self.waits = self.waits.saturating_add(1);
                chain.counted = true;
            }
            return Viewport::Ignored;
        }
        let mut request = watch.key.clone();
        request.anchor = chain.pages.back().unwrap().next.clone();
        chain.pending = true;
        self.store.switch(id, request, now);
        self.accept(id, false);
        let chain = self.chains.get_mut(&id).unwrap();
        if chain.pending
            && range.end == len
            && self.store.entries[&self.store.watches[&id].key]
                .error
                .is_none()
        {
            self.waits = self.waits.saturating_add(1);
            chain.counted = true;
        }
        Viewport::Shifted
    }

    pub fn discard(&mut self, now: Instant) {
        self.store.discard(now);
        for chain in self.chains.values_mut() {
            *chain = Chain::empty();
        }
        self.refresh(now);
    }

    pub fn refresh(&mut self, now: Instant) {
        self.store.invalidate(|_| true, now);
        for (&id, chain) in &mut self.chains {
            chain.pending = true;
            chain.restart = true;
            let mut request = self.store.watches[&id].key.clone();
            request.anchor = None;
            self.store.switch(id, request, now);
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

    pub fn complete(
        &mut self,
        job: Job<Request<F, K>>,
        result: Result<ForwardPage<T, K>, E>,
    ) -> bool {
        self.complete_report(job, result).current
    }

    #[doc(hidden)]
    pub fn complete_report(
        &mut self,
        job: Job<Request<F, K>>,
        result: Result<ForwardPage<T, K>, E>,
    ) -> crate::__private::Completion {
        let key = job.key().clone();
        let checked = result.map_err(PageError::Source).and_then(|page| {
            if page.items.len() > self.limit.get() {
                return Err(PageError::OverLimit);
            }
            if page.next.is_some() && (page.items.is_empty() || page.next == key.anchor) {
                return Err(PageError::InvalidAnchor);
            }
            Ok(page)
        });
        let report = self.store.complete_report(job, checked);
        let observers: Vec<_> = self
            .store
            .watches
            .iter()
            .filter_map(|(&id, w)| (w.key == key).then_some(id))
            .collect();
        for id in observers {
            if report.current {
                self.accept(id, false);
            } else if self.chains[&id].window.is_none() && self.store.entries[&key].data.is_some() {
                self.accept(id, true);
                let chain = self.chains.get_mut(&id).unwrap();
                chain.pending = true;
                chain.restart = true;
            }
        }
        report
    }

    pub fn restoration_index(&self, _id: Observer, window: &Window<T>) -> Option<usize> {
        window.anchor_index
    }
    pub fn snapshot(
        &self,
        id: Observer,
        now: Instant,
    ) -> Option<Snapshot<Window<T>, PageError<E>>> {
        let chain = self.chains.get(&id)?;
        let page = self.store.snapshot(id, now)?;
        Some(Snapshot {
            value: chain.window.clone(),
            data_revision: chain.revision,
            reader_panicked: page.reader_panicked,
            previous: chain.pending && chain.window.is_some(),
            phase: page.phase,
            error: page.error,
        })
    }

    pub fn unsubscribe(&mut self, id: Observer) {
        self.chains.remove(&id);
        self.store.unsubscribe(id);
    }
    pub fn edge_waits(&self) -> u64 {
        self.waits
    }
    pub fn observer_count(&self) -> usize {
        self.chains.len()
    }
    pub fn next_deadline(&self) -> Option<Instant> {
        self.store.next_deadline()
    }
    pub fn take_changed(&mut self) -> Vec<Observer> {
        self.store.take_changed()
    }
    pub fn set_paused(&mut self, paused: bool) {
        self.store.set_paused(paused);
    }
}
