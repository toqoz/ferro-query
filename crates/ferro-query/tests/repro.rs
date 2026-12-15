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

/// Soft invalidation every 80 ms must not starve a 100 ms read.
#[test]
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

/// A filter switch preserves display rows without accepting their viewport.
#[test]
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

/// A distant insertion keeps the current range and its data revision.
#[test]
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

/// A small scroll changes the display anchor without changing the fetch key.
#[test]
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
