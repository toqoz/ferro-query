//! Each filter is the number of rows in this generated sequence.
use super::{Products, SearchFailure};
use ferro_query::{paging::Request, window::Window};

fn row_key(row: &u32) -> u32 {
    *row
}

#[ferro_query_uniffi::infinite_query(Feed, reads = [Products], cursor = row_key, limit = 250, margin = 15)]
pub fn feed(request: Request<u32, u32>) -> Result<Window<u32>, SearchFailure> {
    let end = request.filter;
    let k = request.anchor.unwrap_or(0).min(end);
    Ok(request.collect((0..k).rev(), k..end))
}

use ferro_query::forward::ForwardPage;

/// Simulate a service that can only resume from a continuation token.
#[ferro_query_uniffi::infinite_query(Recent, reads = [Products], forward = 3, limit = 50, margin = 10)]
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
