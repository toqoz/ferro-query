//! Generated search and paging bindings for a sample catalog.
uniffi::setup_scaffolding!();
whit_tracing::export!();
pub mod directory;
pub mod feed;
pub mod writes;
pub struct Products;
pub struct Languages;

#[derive(Clone, uniffi::Enum)]
pub enum SearchFailure {
    PrefixTooLong,
    InvalidToken,
}

#[whit_query_uniffi::query(Search, reads = [Products, Languages])]
fn search(prefix: String) -> Result<Vec<String>, SearchFailure> {
    if prefix.chars().count() > 64 {
        return Err(SearchFailure::PrefixTooLong);
    }
    let prefix = prefix.to_lowercase();
    Ok(["R", "Ruby", "Rust", "Python", "Swift", "Kotlin"]
        .into_iter()
        .filter(|name| name.to_lowercase().starts_with(&prefix))
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_state_is_local_to_the_store() {
        let make = |account: &'static str| {
            SearchStore::with_reader(4, move |key| Ok(vec![format!("{account}/{key}")]))
        };
        let first = make("first");
        let second = make("second");
        let a = first.observe("item".into(), 0, false);
        let b = second.observe("item".into(), 0, false);
        assert!(first.run_one() && second.run_one());
        for (handle, expected) in [(a, "first/item"), (b, "second/item")] {
            let SearchPayload::Updated { value } = handle.snapshot(None).unwrap().payload else {
                panic!("missing data")
            };
            assert_eq!(value, [expected]);
        }
        first.refresh();
        second.refresh();
        assert!(!first.run_one() && !second.run_one());
    }

    #[test]
    fn concurrent_edit_during_a_read_does_not_block_or_replace_the_new_key() {
        use std::sync::{Arc, Barrier};
        let gate = Arc::new(Barrier::new(2));
        let reader_gate = gate.clone();
        let store = SearchStore::with_reader(2, move |key| {
            if key == "old" {
                reader_gate.wait();
                reader_gate.wait();
            }
            Ok(vec![key])
        });
        let h = store.observe("old".into(), 0, false);
        let worker = store.clone();
        let job = std::thread::spawn(move || worker.run_one());
        gate.wait();
        h.set_key("new".into());
        assert!(store.run_one());
        gate.wait();
        assert!(job.join().unwrap());
        assert!(
            matches!(h.snapshot(None).unwrap().payload,SearchPayload::Updated{value} if value==["new"])
        );
    }
}

#[cfg(test)]
mod integration {
    use super::{feed::*, *};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    };
    use whit_query::changes::ChangeBus;

    #[test]
    fn one_commit_reaches_only_matching_stores_once() {
        let bus = ChangeBus::default();
        let searches = SearchStore::new(2);
        let pages = FeedStore::new(2);
        let a = searches.observe("r".into(), 0, true);
        let b = pages.observe(10_000);
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let _s = searches.listen(&bus, move || {
            w.fetch_add(1, SeqCst);
        });
        let w = wakes.clone();
        let _p = pages.listen(&bus, move || {
            w.fetch_add(1, SeqCst);
        });
        assert!(searches.run_one() && pages.run_one());
        let rev = b.snapshot(None).unwrap().revision;
        bus.changed::<Languages>();
        assert_eq!(wakes.load(SeqCst), 1);
        assert!(searches.run_one() && !pages.run_one());
        bus.commit(|batch| {
            batch.mark::<Products>();
            batch.mark::<Languages>();
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(wakes.load(SeqCst), 3);
        assert!(searches.run_one() && pages.run_one());
        assert!(b.snapshot(rev).unwrap().updated.is_none());
        assert!(a.snapshot(None).unwrap().error.is_none());
    }

    #[test]
    fn identical_windows_share_a_read_and_keep_separate_anchors() {
        let pages = FeedStore::new(1);
        let a = pages.observe(10_000);
        let b = pages.observe(10_000);
        assert!(pages.run_one() && !pages.run_one());
        let rev = a.snapshot(None).unwrap().revision.unwrap();
        assert!(b.visible(rev, 230, 240));
        assert!(pages.run_one());
        assert!(!b.visible(rev, 0, 10));
        assert!(a.snapshot(Some(rev)).unwrap().updated.is_none());
        assert_eq!(b.snapshot(None).unwrap().updated.unwrap().items[125], 235);
        let previous = b.snapshot(None).unwrap().revision;
        pages.refresh();
        assert!(pages.run_one() && pages.run_one() && !pages.run_one());
        assert!(b.snapshot(previous).unwrap().updated.is_none());
        let rows = b.snapshot(None).unwrap().updated.unwrap();
        assert_eq!(rows.items[125], 235);
        assert_eq!(rows.items[rows.anchor_index.unwrap() as usize], 230);
    }
}

#[cfg(test)]
mod async_example {
    use std::{
        future::Future,
        pin::pin,
        sync::Arc,
        task::{Context, Poll, Wake, Waker},
    };
    struct Notify(std::thread::Thread);
    impl Wake for Notify {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    fn drive<F: Future>(future: F) -> F::Output {
        let wake = Waker::from(Arc::new(Notify(std::thread::current())));
        let mut cx = Context::from_waker(&wake);
        let mut task = pin!(future);
        loop {
            match task.as_mut().poll(&mut cx) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::park(),
            }
        }
    }
    #[whit_query_uniffi::query(AsyncItem, block_on = drive)]
    async fn async_item(id: u32) -> Result<u32, String> {
        let mut first = true;
        std::future::poll_fn(move |cx| {
            if std::mem::take(&mut first) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok(id))
            }
        })
        .await
    }
    #[test]
    fn async_worker_drives_a_pending_future() {
        let store = AsyncItemStore::new(1);
        let observer = store.observe(42, 0, false);
        assert!(store.run_one());
        assert!(matches!(
            observer.snapshot(None).unwrap().payload,
            AsyncItemPayload::Updated { value: 42 }
        ));
    }
}

#[test]
fn unwinding_readers_release_all_three_store_types() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let fail = AtomicBool::new(true);
    let search = SearchStore::with_reader(0, move |_| {
        assert!(!fail.swap(false, Ordering::Relaxed));
        Ok(vec!["recovered".to_owned()])
    });
    let view = search.observe(String::new(), 0, false);
    assert!(search.run_one() && !search.run_one());
    assert!(view.snapshot(None).unwrap().reader_panicked);
    search.refresh();
    assert!(search.run_one());
    let frame = view.snapshot(None).unwrap();
    assert!(frame.revision.is_some() && !frame.reader_panicked);
    let pages = feed::FeedStore::with_reader(0, |_| panic!("seek"));
    let a = pages.observe(10);
    assert!(pages.run_one() && !pages.run_one());
    assert!(a.snapshot(None).unwrap().reader_panicked);
    let forward = feed::RecentStore::with_reader(0, |_| panic!("token"));
    let b = forward.observe(10);
    assert!(forward.run_one() && !forward.run_one());
    assert!(b.snapshot(None).unwrap().reader_panicked);
}

#[test]
fn slow_window_reports_elapsed_time_and_a_single_wait() {
    use std::time::Duration;
    let store = feed::FeedStore::with_reader(0, |req| {
        std::thread::sleep(Duration::from_millis(30));
        feed::feed(req)
    });
    let view = store.observe(1000);
    assert!(store.run_one());
    assert!(store.last_read_us().unwrap() >= 30_000);
    let revision = view.snapshot(None).unwrap().revision.unwrap();
    assert!(view.visible(revision, 230, 240));
    assert!(!view.visible(revision, 240, 250));
    assert!(!view.visible(revision, 242, 250));
    assert_eq!(store.edge_waits(), 1);
    assert!(store.run_one());
    assert!(view.snapshot(Some(revision)).unwrap().updated.is_some());
}
