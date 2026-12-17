//! Bounded reads for sources that can seek by a stable total order.
//! The cursor includes a unique tie breaker, e.g. (timestamp, id).
use std::num::NonZeroUsize;

/// A request can serve as a Store key. Its anchor belongs to the observer.
/// The source must read both sides from the same consistent snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Seek<K> {
    pub anchor: K,
    pub limit: NonZeroUsize,
}

/// A contiguous slice in display order. The anchor index points at the
/// successor of a deleted key, falling back to the last predecessor.
#[derive(Debug, PartialEq, Eq)]
pub struct Window<T> {
    pub items: Vec<T>,
    pub anchor_index: Option<usize>,
    pub has_before: bool,
    pub has_after: bool,
}

impl<K> Seek<K> {
    /// Supply rows strictly before the cursor in reverse order, and rows
    /// starting at the cursor in forward order. Both must be gap-free.
    /// Reads at most limit + 2 rows in total, including boundary probes.
    pub fn collect<T>(
        &self,
        before: impl IntoIterator<Item = T>,
        at_or_after: impl IntoIterator<Item = T>,
    ) -> Window<T> {
        let limit = self.limit.get();
        let mut left = before.into_iter().fuse();
        let mut right = at_or_after.into_iter().fuse();
        // Reserve a row for the anchor even with a one-row window.
        let mut items: Vec<T> = left.by_ref().take(limit / 2).collect();
        let split = items.len();
        items.extend(right.by_ref().take(limit - split));
        let right_count = items.len() - split;
        // Near the end, fill spare capacity from the other direction.
        let spare = limit - items.len();
        items.extend(left.by_ref().take(spare));
        items[split..].rotate_left(right_count);
        let pivot = items.len() - right_count;
        items[..pivot].reverse();
        Window {
            anchor_index: if right_count > 0 {
                Some(pivot)
            } else {
                pivot.checked_sub(1)
            },
            items,
            has_before: left.next().is_some(),
            has_after: right.next().is_some(),
        }
    }
}
