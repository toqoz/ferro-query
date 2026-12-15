//! Handwritten UniFFI boundary for a prefix search over a small catalog.
use ferro_query::{Observer, Options, Payload, Phase, Store};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

uniffi::setup_scaffolding!();
mod feed;

type Queries = Store<String, Vec<String>, std::convert::Infallible>;

#[derive(uniffi::Object)]
pub struct Catalog {
    queries: Arc<Mutex<Queries>>,
}

#[derive(uniffi::Object)]
pub struct Search {
    queries: Arc<Mutex<Queries>>,
    id: Observer,
}

#[derive(uniffi::Enum)]
pub enum Results {
    Missing,
    Unchanged,
    Updated { items: Vec<String> },
}

#[derive(uniffi::Enum)]
pub enum SearchPhase {
    Waiting,
    Queued,
    Fetching,
    Idle,
}

#[derive(uniffi::Record)]
pub struct SearchSnapshot {
    pub revision: Option<u64>,
    pub results: Results,
    pub previous: bool,
    pub phase: SearchPhase,
}

#[uniffi::export]
impl Catalog {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            queries: Arc::new(Mutex::new(Store::new(8))),
        })
    }

    pub fn observe(&self, prefix: String, debounce_ms: u32, keep_previous: bool) -> Arc<Search> {
        let options = Options {
            debounce: Duration::from_millis(debounce_ms.into()),
            keep_previous,
        };
        let id = self
            .queries
            .lock()
            .unwrap()
            .observe(prefix, options, Instant::now());
        Arc::new(Search {
            queries: self.queries.clone(),
            id,
        })
    }

    pub fn prefetch(&self, prefix: String) -> bool {
        self.queries
            .lock()
            .unwrap()
            .prefetch(prefix, Instant::now())
    }

    pub fn refresh(&self) {
        self.queries
            .lock()
            .unwrap()
            .invalidate(|_| true, Instant::now());
    }

    /// The host calls this on a worker. Never hold the store lock across a read.
    pub fn run_one(&self) -> bool {
        let job = self.queries.lock().unwrap().take_ready(Instant::now());
        let Some(job) = job else {
            return false;
        };
        let prefix = job.key().to_lowercase();
        let items = ["R", "Ruby", "Rust", "Python", "Swift", "Kotlin"]
            .into_iter()
            .filter(|name| name.to_lowercase().starts_with(&prefix))
            .map(str::to_owned)
            .collect();
        self.queries.lock().unwrap().complete(job, Ok(items));
        true
    }

    /// None means there is no timer to arm. Round up to avoid a busy loop.
    pub fn wake_after_ms(&self) -> Option<u64> {
        self.queries.lock().unwrap().next_deadline().map(|t| {
            t.saturating_duration_since(Instant::now())
                .as_nanos()
                .div_ceil(1_000_000) as u64
        })
    }

    pub fn take_changed(&self) -> Vec<u64> {
        self.queries
            .lock()
            .unwrap()
            .take_changed()
            .into_iter()
            .map(Observer::token)
            .collect()
    }
}

#[uniffi::export]
impl Search {
    pub fn token(&self) -> u64 {
        self.id.token()
    }

    pub fn set_prefix(&self, prefix: String) {
        self.queries
            .lock()
            .unwrap()
            .switch(self.id, prefix, Instant::now());
    }

    pub fn snapshot(&self, applied: Option<u64>) -> Option<SearchSnapshot> {
        let state = self
            .queries
            .lock()
            .unwrap()
            .snapshot(self.id, Instant::now())?;
        Some(SearchSnapshot {
            revision: state.data_revision,
            previous: state.previous,
            phase: match state.phase {
                Phase::Waiting => SearchPhase::Waiting,
                Phase::Queued => SearchPhase::Queued,
                Phase::Fetching => SearchPhase::Fetching,
                Phase::Idle => SearchPhase::Idle,
            },
            results: match state.payload(applied) {
                Payload::Missing => Results::Missing,
                Payload::Unchanged => Results::Unchanged,
                Payload::Updated(items) => Results::Updated {
                    items: items.clone(),
                },
            },
        })
    }

    pub fn unsubscribe(&self) {
        self.queries.lock().unwrap().unsubscribe(self.id);
    }
}
impl Drop for Search {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}
