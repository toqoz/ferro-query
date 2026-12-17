//! Each filter is the number of rows in this generated sequence.
use super::{Products, SearchFailure};
use whit_query::{paging::Request, window::Window};

fn row_key(row: &u32) -> u32 {
    *row
}

#[whit_query_uniffi::infinite_query(Feed, reads = [Products], cursor = row_key, position = 1, limit = 250, margin = 15)]
pub fn feed(request: Request<u32, u32>) -> Result<Window<u32>, SearchFailure> {
    let end = request.filter;
    let k = request.anchor.unwrap_or(0).min(end);
    Ok(request.collect((0..k).rev(), k..end))
}

use whit_query::forward::ForwardPage;

/// Simulate a service that can only resume from a continuation token.
#[whit_query_uniffi::infinite_query(Recent, reads = [Products], forward = 3, limit = 50, margin = 10)]
pub fn recent(req: Request<u32, String>) -> Result<ForwardPage<u32, String>, SearchFailure> {
    let start = match req.anchor {
        None => 0,
        Some(token) => token
            .strip_prefix("after-")
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or(SearchFailure::InvalidToken)?,
    };
    let end = start.saturating_add(req.limit.get() as u32).min(req.filter);
    Ok(ForwardPage {
        items: (start..end).collect(),
        next: (end < req.filter).then(|| format!("after-{end}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_token_survives_a_new_store_and_validates_its_filter_and_schema() {
        let store = FeedStore::new(0);
        let observer = store.observe(10_000);
        assert!(store.run_one());
        let revision = observer.snapshot(None).unwrap().revision.unwrap();
        let token = observer.position_at(revision, 20).unwrap();
        // Without position_name, the query name follows the Rust path.
        assert!(token.contains("whit_catalog::feed::Feed"), "{token}");
        let reopened = FeedStore::new(0);
        assert_eq!(reopened.position_anchor(10_000, token.clone()), Some(20));
        assert_eq!(reopened.position_anchor(9_999, token.clone()), None);
        assert_eq!(reopened.position_anchor(10_000, "invalid".into()), None);
        let mut changed: serde_json::Value = serde_json::from_str(&token).unwrap();
        changed[0] = 2.into();
        assert_eq!(reopened.position_anchor(10_000, changed.to_string()), None);

        observer.set_filter(5);
        assert_eq!(observer.position_at(revision, 20), None);
        let restored = reopened.observe_at(10_000, reopened.position_anchor(10_000, token));
        assert!(reopened.run_one());
        let rows = restored.snapshot(None).unwrap().updated.unwrap();
        assert_eq!(rows.items[rows.anchor_index.unwrap() as usize], 20);
        assert!(rows.anchor_exact);
    }
}
