//! Reproductions from a review of b2bea92. Each test states the expected
//! behavior and fails today. Run them with `cargo test -- --ignored`.
//! Remove the `ignore` attribute together with the corresponding fix.
use ferro_query::{
    Options, Payload, Phase, Store,
    paging::{Pager, Request, Viewport},
    window::Window,
};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

type Pages = Pager<(), i32, i32, &'static str>;
fn pager() -> Pages {
    Pages::new(250.try_into().unwrap(), 15, 0, |v| *v)
}
fn read(q: &Request<(), i32>, rows: &BTreeSet<i32>) -> Window<i32> {
    let k = q.anchor.unwrap_or(i32::MIN);
    q.collect(rows.range(..k).rev().copied(), rows.range(k..).copied())
}
fn drain(p: &mut Pages, rows: &BTreeSet<i32>, t: Instant) {
    while let Some(job) = p.take_ready(t) {
        let result = read(job.key(), rows);
        p.complete(job, Ok(result));
    }
}
fn view(p: &Pages, id: ferro_query::Observer, t: Instant) -> (u64, Vec<i32>) {
    let s = p.snapshot(id, t).unwrap();
    (s.data_revision.unwrap(), s.value.unwrap().items.clone())
}

/// A read takes 100 ms and a write commits 80 ms into every read, e.g. a sync
/// applying batches on slow storage. Each result is discarded as overtaken, so
/// the view shows nothing for as long as the writes continue.
///
/// Only one read per key runs at a time, so an overtaken result is still the
/// newest data available for that key. Expected: publish it, keep the key
/// stale, and read again.
#[test]
#[ignore = "known failure: overtaken reads are discarded, so a view can starve under continuous writes"]
fn reads_overtaken_by_writes_still_deliver_a_value() {
    let mut store = Store::<&str, u32, ()>::new(0);
    let mut now = Instant::now();
    let id = store.observe("list", Options::default(), now);
    for version in 1..=5 {
        let job = store
            .take_ready(now)
            .expect("a stale key with demand stays eligible");
        now += ms(80);
        store.invalidate(|_| true, now);
        now += ms(20);
        store.complete(job, Ok(version));
        let snap = store.snapshot(id, now).unwrap();
        assert_eq!(
            snap.value.as_deref(),
            Some(&version),
            "an overtaken read is still the newest data for its key"
        );
        assert_ne!(
            snap.phase,
            Phase::Idle,
            "the key stays due for another read"
        );
    }
    // The writes stop. The next read settles the key.
    let job = store.take_ready(now).unwrap();
    store.complete(job, Ok(6));
    let snap = store.snapshot(id, now).unwrap();
    assert_eq!((snap.value.as_deref(), snap.phase), (Some(&6), Phase::Idle));
    assert!(store.take_ready(now).is_none());
}

/// Typing in a search field above a paged list. Every filter change clears the
/// window, so the list is empty until the first read for the new filter
/// completes. Expected: keep showing the last window, flagged as previous
/// data, until the new one arrives.
#[test]
#[ignore = "known failure: set_filter clears the previous window, so the list blanks on every filter change"]
fn a_filter_change_keeps_the_previous_window_until_the_new_one_arrives() {
    let t = Instant::now();
    let mut p = Pager::<&str, u32, u32, ()>::new(10.try_into().unwrap(), 1, 0, |v| *v);
    let id = p.observe("r", None, t);
    let job = p.take_ready(t).unwrap();
    let window = job.key().collect([], 0..50);
    p.complete(job, Ok(window));
    let before = p.snapshot(id, t).unwrap();
    let revision = before.data_revision.unwrap();
    let rows = before.value.unwrap().items.clone();

    assert!(p.set_filter(id, "ru", t));
    let during = p.snapshot(id, t).unwrap();
    assert_eq!(
        during.value.as_ref().map(|w| &w.items),
        Some(&rows),
        "the list must not blank while the new filter loads"
    );
    assert!(during.previous);
    assert_eq!(during.payload(Some(revision)), Payload::Unchanged);
    // Indices into the placeholder belong to another result set.
    assert_eq!(p.visible(id, revision, 8..10, t), Viewport::Ignored);

    let job = p.take_ready(t).unwrap();
    assert_eq!((job.key().filter, job.key().anchor), ("ru", None));
    let window = job.key().collect([], 0..2);
    p.complete(job, Ok(window));
    let after = p.snapshot(id, t).unwrap();
    assert!(!after.previous);
    assert_eq!(after.value.unwrap().items, [0, 1]);
}

/// Reading around row 5000 while a sync prepends ten rows at the head. No row
/// of the displayed window changed, yet refresh rekeys the request to the
/// first visible row and delivers a different 250-row slice (4875.. becomes
/// 4850..). Expected: reread the same request and publish nothing.
#[test]
#[ignore = "known failure: refresh rekeys to the first visible row and replaces a window whose rows did not change"]
fn a_change_outside_the_window_delivers_nothing() {
    let t = Instant::now();
    let mut rows: BTreeSet<i32> = (0..10_000).collect();
    let mut p = pager();
    let id = p.observe((), Some(5000), t);
    drain(&mut p, &rows, t);
    let (revision, items) = view(&p, id, t);
    // Twelve rows in the middle of the window, far from both edges.
    assert_eq!(p.visible(id, revision, 100..112, t), Viewport::Recorded);

    rows.extend(-10..0);
    p.refresh(t);
    drain(&mut p, &rows, t);
    let after = p.snapshot(id, t).unwrap();
    assert_eq!(
        after.data_revision,
        Some(revision),
        "no row of this window changed"
    );
    assert_eq!(after.payload(Some(revision)), Payload::Unchanged);
    assert!(!after.previous);
    assert_eq!(after.value.unwrap().items, items);
}

/// The same effect without any source change: after scrolling three rows down
/// from the head, an unrelated write to the collection flags the displayed
/// rows as previous data and then replaces them with an identical slice under
/// a new revision. Expected: the rows stay current and nothing is published.
#[test]
#[ignore = "known failure: refresh after a small scroll marks the window as previous data and republishes it"]
fn a_refresh_without_changes_is_silent_after_a_small_scroll() {
    let t = Instant::now();
    let rows: BTreeSet<i32> = (0..10_000).collect();
    let mut p = pager();
    let id = p.observe((), None, t);
    drain(&mut p, &rows, t);
    let (revision, items) = view(&p, id, t);
    assert_eq!(p.visible(id, revision, 3..15, t), Viewport::Recorded);

    p.refresh(t);
    assert!(
        !p.snapshot(id, t).unwrap().previous,
        "the displayed rows still belong to this request"
    );
    drain(&mut p, &rows, t);
    let after = p.snapshot(id, t).unwrap();
    assert_eq!(after.data_revision, Some(revision));
    assert_eq!(after.payload(Some(revision)), Payload::Unchanged);
    assert_eq!(after.value.unwrap().items, items);
}
