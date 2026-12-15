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
