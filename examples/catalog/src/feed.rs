//! A seekable 10,000-row source. The source never builds the full list.
use ferro_query::{
    Observer,
    paging::{Pager, Viewport},
};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Instant,
};

type Pages = Pager<(), u32, u32, Infallible>;

#[derive(uniffi::Object)]
pub struct Feed {
    pages: Mutex<Pages>,
    observer: Observer,
}

#[derive(uniffi::Record)]
pub struct Rows {
    pub revision: u64,
    pub items: Vec<u32>,
    pub has_before: bool,
    pub has_after: bool,
}

#[uniffi::export]
impl Feed {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        let mut pages = Pager::new(250.try_into().unwrap(), 15, 0, |key| *key);
        let observer = pages.observe((), None, Instant::now());
        Arc::new(Self {
            pages: Mutex::new(pages),
            observer,
        })
    }

    pub fn token(&self) -> u64 {
        self.observer.token()
    }

    pub fn visible(&self, revision: u64, start: u32, end: u32) -> bool {
        self.pages.lock().unwrap().visible(
            self.observer,
            revision,
            start as usize..end as usize,
            Instant::now(),
        ) == Viewport::Shifted
    }

    pub fn run_one(&self) -> bool {
        let job = self.pages.lock().unwrap().take_ready(Instant::now());
        let Some(job) = job else {
            return false;
        };
        let k = job.key().anchor.unwrap_or(0);
        let window = job.key().collect((0..k).rev(), k..10_000);
        self.pages.lock().unwrap().complete(job, Ok(window));
        true
    }

    pub fn take_changed(&self) -> Vec<u64> {
        self.pages
            .lock()
            .unwrap()
            .take_changed()
            .into_iter()
            .map(Observer::token)
            .collect()
    }

    /// No payload before the initial read or while the previous window is current.
    pub fn rows(&self, applied: Option<u64>) -> Option<Rows> {
        let s = self
            .pages
            .lock()
            .unwrap()
            .snapshot(self.observer, Instant::now())?;
        let revision = s.data_revision?;
        if applied == Some(revision) {
            return None;
        }
        let window = s.value?;
        Some(Rows {
            revision,
            items: window.items.clone(),
            has_before: window.has_before,
            has_after: window.has_after,
        })
    }

    pub fn unsubscribe(&self) {
        self.pages.lock().unwrap().unsubscribe(self.observer);
    }
}
