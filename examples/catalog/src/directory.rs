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

#[whit_query_uniffi::infinite_query(Directory, keep_previous = true, debounce_ms = 80, reads = [Products], cursor = key, position = 1, position_name = "catalog.directory", limit = 250, margin = 15)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_position_name_replaces_the_module_path() {
        let store = DirectoryStore::new(0);
        let observer = store.observe(String::new());
        assert!(store.run_one());
        let revision = observer.snapshot(None).unwrap().revision.unwrap();
        let token = observer.position_at(revision, 3).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&token).unwrap();
        assert_eq!(saved[1], "catalog.directory");
        assert!(store.position_anchor(String::new(), token).is_some());
    }
}
