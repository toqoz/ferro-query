use std::{collections::BTreeSet, time::Instant};
use whit_query::{
    Observer,
    paging::{Pager, Request, Viewport},
    window::Window,
};

type Pages = Pager<(), i32, i32, &'static str>;
fn pager() -> Pages {
    Pages::new(250.try_into().unwrap(), 15, 2, |v| *v)
}
fn read(q: &Request<(), i32>, rows: &BTreeSet<i32>) -> Window<i32> {
    let k = q.anchor.unwrap_or(i32::MIN);
    q.collect(rows.range(..k).rev().copied(), rows.range(k..).copied())
}
fn drain(p: &mut Pages, rows: &BTreeSet<i32>, t: Instant) -> usize {
    let mut n = 0;
    while let Some(job) = p.take_ready(t) {
        let result = read(job.key(), rows);
        assert!(p.complete(job, Ok(result)));
        n += 1;
    }
    n
}
fn view(p: &Pages, id: Observer, t: Instant) -> (u64, Vec<i32>) {
    let s = p.snapshot(id, t).unwrap();
    (s.data_revision.unwrap(), s.value.unwrap().items.clone())
}

#[test]
fn walk_ten_thousand_rows_in_both_directions_without_gaps() {
    let t = Instant::now();
    let rows = (0..10_000).collect();
    let mut p = pager();
    let id = p.observe((), None, t);
    let mut reads = 0;
    for key in (0..10_000).chain((0..10_000).rev()) {
        reads += drain(&mut p, &rows, t);
        let snapshot = p.snapshot(id, t).unwrap();
        let w = snapshot.value.unwrap();
        assert_eq!(w.items.len(), 250);
        let i = w.items.binary_search(&key).unwrap();
        assert_eq!(w.items[0] + i as i32, key);
        p.visible(id, snapshot.data_revision.unwrap(), i..i + 1, t);
    }
    assert!((100..200).contains(&reads), "unexpected reads: {reads}");
}

#[test]
fn independent_views_rebase_after_inserts_and_deletion() {
    let t = Instant::now();
    let mut rows: BTreeSet<_> = (0..10_000).collect();
    let mut p = pager();
    let a = p.observe((), None, t);
    let b = p.observe((), None, t);
    assert_eq!(drain(&mut p, &rows, t), 1);
    let rev = view(&p, a, t).0;
    assert_eq!(p.visible(a, rev, 0..10, t), Viewport::Recorded);
    assert_eq!(p.visible(b, rev, 230..240, t), Viewport::Shifted);
    assert_eq!(drain(&mut p, &rows, t), 1);
    assert_eq!(p.visible(b, rev, 0..10, t), Viewport::Ignored);
    let (new_rev, items) = view(&p, b, t);
    let index = items.binary_search(&245).unwrap();
    p.visible(b, new_rev, index..index + 10, t);
    rows.extend(-100..0);
    rows.remove(&245);
    p.refresh(t);
    assert_eq!(drain(&mut p, &rows, t), 2);
    assert_eq!(view(&p, a, t).1[0], -100);
    let current = p.snapshot(b, t).unwrap().value.unwrap();
    assert_eq!(
        current.items[p.restoration_index(b, &current).unwrap()],
        246
    );
}

#[test]
fn refresh_overtakes_a_pending_shift_and_an_error_keeps_the_window() {
    let t = Instant::now();
    let mut rows: BTreeSet<_> = (0..1000).collect();
    let mut p = pager();
    let id = p.observe((), None, t);
    drain(&mut p, &rows, t);
    let (rev, initial) = view(&p, id, t);
    assert_eq!(p.visible(id, rev, 0..251, t), Viewport::Ignored);
    assert_eq!(p.visible(id, rev, 240..249, t), Viewport::Shifted);
    let slow = p.take_ready(t).unwrap();
    let obsolete = read(slow.key(), &rows);
    rows.remove(&240);
    p.refresh(t);
    assert!(!p.complete(slow, Ok(obsolete)));
    let retry = p.take_ready(t).unwrap();
    assert_eq!(retry.key().anchor, Some(240));
    p.complete(retry, Err("offline"));
    assert_eq!(view(&p, id, t).1, initial);
    p.refresh(t);
    drain(&mut p, &rows, t);
    assert!(!view(&p, id, t).1.contains(&240));
    p.unsubscribe(id);
    p.refresh(t);
    assert!(p.take_ready(t).is_none());
}

#[test]
fn bad_source_rows_do_not_replace_the_last_good_window() {
    use whit_query::paging::PageError;
    let t = Instant::now();
    let mut p = pager();
    let id = p.observe((), None, t);
    let rows = (0..500).collect();
    drain(&mut p, &rows, t);
    let before = view(&p, id, t);
    for err in [
        PageError::Unordered,
        PageError::InvalidAnchor,
        PageError::OverLimit,
    ] {
        p.refresh(t);
        let job = p.take_ready(t).unwrap();
        let mut w = read(job.key(), &rows);
        match err {
            PageError::Unordered => w.items[1] = w.items[0],
            PageError::InvalidAnchor => w.anchor_index = Some(1),
            PageError::OverLimit => w.items.push(250),
            _ => unreachable!(),
        }
        p.complete(job, Ok(w));
        assert_eq!(view(&p, id, t), before);
        assert_eq!(p.snapshot(id, t).unwrap().error.as_deref(), Some(&err));
    }
}

#[test]
fn random_edits_and_direction_changes_match_a_sorted_reference() {
    let mut p = pager();
    let t = Instant::now();
    let mut rows: BTreeSet<i32> = (0..1000).collect();
    let id = p.observe((), None, t);
    let mut seed = 12345u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 8
    };
    for _ in 0..2000 {
        drain(&mut p, &rows, t);
        let (rev, items) = view(&p, id, t);
        let full: Vec<_> = rows.iter().copied().collect();
        let index = full.binary_search(&items[0]).unwrap();
        assert_eq!(items, full[index..index + 250]);
        let start = next() as usize % 240;
        let anchor = items[start];
        p.visible(id, rev, start..start + 10, t);
        let slow = p.take_ready(t).map(|job| {
            let old = read(job.key(), &rows);
            (job, old)
        });
        let key = anchor + (next() % 100) as i32 - 50;
        if !rows.insert(key) {
            rows.remove(&key);
        }
        p.refresh(t);
        if let Some((job, old)) = slow {
            assert!(!p.complete(job, Ok(old)));
        }
        drain(&mut p, &rows, t);
        let current = p.snapshot(id, t).unwrap().value.unwrap();
        let expected = if index + start == 0 {
            rows.first().unwrap()
        } else {
            rows.range(anchor..).next().or(rows.last()).unwrap()
        };
        assert_eq!(
            current.items[p.restoration_index(id, &current).unwrap()],
            *expected
        );
    }
}

#[test]
fn explicit_clear_discards_previous_window_and_late_work() {
    let t = Instant::now();
    let mut p = Pager::<u32, u32, u32, ()>::new(10.try_into().unwrap(), 1, 1, |v| *v);
    let id = p.observe(50, None, t);
    let first = p.take_ready(t).unwrap();
    let w = first.key().collect([], 0..50);
    p.complete(first, Ok(w));
    let rev = p.snapshot(id, t).unwrap().data_revision.unwrap();
    assert_eq!(p.visible(id, rev, 8..10, t), Viewport::Shifted);
    let late = p.take_ready(t).unwrap();
    assert!(p.set_filter_with(id, 2, Default::default(), t));
    assert!(!p.set_filter_with(id, 2, Default::default(), t));
    assert!(p.snapshot(id, t).unwrap().value.is_none());
    let job = p.take_ready(t).unwrap();
    assert_eq!(job.key().anchor, None);
    let w = job.key().collect([], 0..2);
    p.complete(job, Ok(w));
    let old = late.key().collect((0..9).rev(), 9..50);
    p.complete(late, Ok(old));
    assert_eq!(p.snapshot(id, t).unwrap().value.unwrap().items, [0, 1]);
}

#[test]
fn edge_waits_count_a_delayed_shift_once_per_revision() {
    let t = Instant::now();
    let rows = (0..1000).collect();
    let mut pages = pager();
    let id = pages.observe((), None, t);
    drain(&mut pages, &rows, t);
    let revision = view(&pages, id, t).0;
    assert_eq!(pages.visible(id, revision, 230..240, t), Viewport::Shifted);
    assert_eq!(pages.edge_waits(), 0);
    pages.visible(id, revision, 240..250, t);
    pages.visible(id, revision, 242..250, t);
    assert_eq!(pages.edge_waits(), 1);
    drain(&mut pages, &rows, t);
    pages.visible(id, revision, 240..250, t);
    assert_eq!(pages.edge_waits(), 1);
}

#[test]
fn same_range_survives_a_distant_insert_and_reseeks_after_large_local_edits() {
    let t = Instant::now();
    let mut p = pager();
    let mut rows: BTreeSet<_> = (0..10000).map(|i| i * 1000).collect();
    let id = p.observe((), Some(5000000), t);
    drain(&mut p, &rows, t);
    let (rev, items) = view(&p, id, t);
    p.visible(id, rev, 100..110, t);
    rows.extend(-10..0);
    p.refresh(t);
    assert_eq!(drain(&mut p, &rows, t), 1);
    assert_eq!(view(&p, id, t).0, rev);
    rows.extend(4999001..4999300);
    p.refresh(t);
    assert_eq!(drain(&mut p, &rows, t), 2);
    assert!(view(&p, id, t).1.contains(&items[100]));
}

#[test]
fn filter_preview_is_local_and_debounced() {
    let t = Instant::now();
    let mut p = Pager::<u32, u32, u32, ()>::new(10.try_into().unwrap(), 1, 1, |v| *v);
    let id = p.observe(1, None, t);
    let first = p.take_ready(t).unwrap();
    let w = first.key().collect([], 0..10);
    p.complete(first, Ok(w));
    let delay = std::time::Duration::from_millis(80);
    let opts = whit_query::Options {
        keep_previous: true,
        debounce: delay,
    };
    p.set_filter_with(id, 2, opts, t);
    p.set_filter_with(id, 3, opts, t);
    assert!(p.snapshot(id, t).unwrap().previous);
    assert!(p.take_ready(t).is_none());
    assert_eq!(p.take_ready(t + delay).unwrap().key().filter, 3);
}

#[test]
fn position_is_the_displayed_cursor_and_rejects_noncurrent_windows() {
    let t = Instant::now();
    // A cursor isn't the row's identity and the first row isn't the fetch anchor.
    let mut p = Pager::<bool, (u32, u32), (u32, u32), ()>::new(
        5.try_into().unwrap(),
        0,
        2,
        |&(id, order)| (order, id),
    );
    let a = p.observe(false, None, t);
    let job = p.take_ready(t).unwrap();
    let result = job
        .key()
        .collect([], [(9, 1), (3, 2), (7, 3), (1, 4), (2, 5)]);
    assert!(p.complete(job, Ok(result)));
    let rev = p.snapshot(a, t).unwrap().data_revision.unwrap();
    assert_eq!(p.position_at(a, rev, 0, t), Some((false, (1, 9))));
    assert_eq!(p.position_at(a, rev, 2, t), Some((false, (3, 7))));
    assert_eq!(p.position_at(a, rev, 5, t), None);
    assert_eq!(p.position_at(a, rev.wrapping_add(1), 0, t), None);
    p.set_filter(a, true, t);
    assert_eq!(p.position_at(a, rev, 0, t), None);
    p.unsubscribe(a);
    assert_eq!(p.position_at(a, rev, 0, t), None);
}

#[test]
fn a_missing_saved_anchor_is_distinguished_from_an_exact_match() {
    let t = Instant::now();
    let mut p = pager();
    let id = p.observe((), Some(245), t);
    let mut rows = (0..500).collect();
    drain(&mut p, &rows, t);
    let window = p.snapshot(id, t).unwrap().value.unwrap();
    assert!(p.anchor_exact(id, &window));
    rows.remove(&245);
    p.refresh(t);
    drain(&mut p, &rows, t);
    let window = p.snapshot(id, t).unwrap().value.unwrap();
    assert_eq!(window.items[p.restoration_index(id, &window).unwrap()], 246);
    assert!(!p.anchor_exact(id, &window));
}
