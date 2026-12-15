use ferro_query::window::{Seek, Window};
use std::{cell::Cell, collections::BTreeSet};

fn read(rows: &BTreeSet<i32>, anchor: i32, size: usize) -> Window<i32> {
    let request = Seek {
        anchor,
        limit: size.try_into().unwrap(),
    };
    let visits = Cell::new(0);
    let count = |_: &&i32| visits.set(visits.get() + 1);
    let window = request.collect(
        rows.range(..request.anchor).rev().inspect(count).copied(),
        rows.range(request.anchor..).inspect(count).copied(),
    );
    assert!(visits.get() <= size + 2);
    window
}

#[test]
fn mutations_near_and_far_from_the_visible_row() {
    let mut rows: BTreeSet<_> = (0..10_000).map(|n| n * 100).collect();
    let anchor = 49900;
    let initial = read(&rows, anchor, 250);
    rows.extend(-10..0);
    assert_eq!(read(&rows, anchor, 250), initial);
    rows.extend(45000..55000);
    let dense = read(&rows, anchor, 250);
    assert_eq!(dense.items.len(), 250);
    assert_eq!(dense.items[dense.anchor_index.unwrap()], anchor);
    rows.remove(&anchor);
    let deleted = read(&rows, anchor, 250);
    assert_eq!(deleted.items[deleted.anchor_index.unwrap()], anchor + 1);
}

#[test]
fn compare_every_small_window_to_an_ordered_slice() {
    for len in 0..=32 {
        let values: Vec<_> = (0..len).map(|n| n * 2).collect();
        let rows = values.iter().copied().collect();
        for anchor in -1..=2 * len + 1 {
            for size in 1..=35 {
                let w = read(&rows, anchor, size);
                let pivot = values.partition_point(|&v| v < anchor);
                let start = pivot
                    .saturating_sub(size / 2)
                    .min(values.len().saturating_sub(size));
                let end = (start + size).min(values.len());
                assert_eq!(w.items, values[start..end]);
                assert_eq!(w.has_before, start > 0);
                assert_eq!(w.has_after, end < values.len());
                assert_eq!(
                    w.anchor_index,
                    values
                        .len()
                        .checked_sub(1)
                        .map(|last| pivot.min(last) - start)
                );
            }
        }
    }
}
