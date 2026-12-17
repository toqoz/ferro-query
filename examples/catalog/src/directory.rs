//! Shared data source for the manual and generated mobile paths.
use crate::{
    Products,
    writes::{Inventory, WriteFailure},
};
use std::sync::atomic::Ordering;
use whit_query::{paging::Request, window::Window};

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ProductRow {
    pub id: u32,
    pub name: String,
}

fn key(row: &ProductRow) -> u32 {
    row.id
}

#[whit_query_uniffi::infinite_query(Directory, keep_previous = true, debounce_ms = 80, reads = [Products], cursor = key, position = 1, limit = 250, margin = 15)]
fn directory(req: Request<String, u32>) -> Result<Window<ProductRow>, WriteFailure> {
    Ok(Inventory::demo().read(req))
}

impl Inventory {
    pub(crate) fn read(&self, req: Request<String, u32>) -> Window<ProductRow> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let data = self.data.lock().unwrap();
        let start = data
            .rows
            .partition_point(|(id, _)| *id < req.anchor.unwrap_or(0));
        let filter = req.filter.to_ascii_lowercase();
        let matches = |(id, name): &(u32, String)| {
            (filter.is_empty() || name.to_ascii_lowercase().contains(&filter)).then(|| ProductRow {
                id: *id,
                name: name.clone(),
            })
        };
        req.collect(
            data.rows[..start].iter().rev().filter_map(matches),
            data.rows[start..].iter().filter_map(matches),
        )
    }
}

#[whit_query_uniffi::command(writes = [Products])]
pub fn prepend(products: &Inventory, count: u32) -> Result<(), WriteFailure> {
    let mut data = products.data.lock().unwrap();
    let end = data.rows.first().map_or(1, |r| r.0);
    let start = end.checked_sub(count).ok_or(WriteFailure::Full)?;
    data.rows
        .splice(..0, (start..end).map(|id| (id, format!("New {id}"))));
    Ok(())
}
