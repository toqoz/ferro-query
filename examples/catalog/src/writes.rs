//! One catalog per session. Reads and writes capture the same private data.
use crate::{Products, SearchStore, feed::FeedStore};
use ferro_query::changes::ChangeBus;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum WriteFailure {
    EmptyName,
    Duplicate,
    Missing,
    Full,
}

#[derive(Default)]
pub struct Inventory(Mutex<Contents>);

#[derive(Default)]
struct Contents {
    next_id: u32,
    rows: Vec<(u32, String)>,
}

#[ferro_query_uniffi::command(writes = [Products])]
fn add_product(products: &Inventory, name: String) -> Result<String, WriteFailure> {
    let name = name.trim();
    if name.is_empty() {
        return Err(WriteFailure::EmptyName);
    }
    let mut data = products.0.lock().unwrap();
    if data.rows.iter().any(|(_, n)| n == name) {
        return Err(WriteFailure::Duplicate);
    }
    let id = data.next_id.checked_add(1).ok_or(WriteFailure::Full)?;
    data.next_id = id;
    data.rows.push((id, name.to_owned()));
    Ok(name.to_owned())
}

#[ferro_query_uniffi::command(RemoveProduct, writes = [Products], concurrency = parallel)]
fn remove_product(products: &Inventory, name: String) -> Result<(), WriteFailure> {
    let mut data = products.0.lock().unwrap();
    let i = data
        .rows
        .iter()
        .position(|(_, n)| n == name.trim())
        .ok_or(WriteFailure::Missing)?;
    data.rows.remove(i);
    Ok(())
}

#[derive(uniffi::Object)]
pub struct CatalogSession {
    searches: Arc<SearchStore>,
    feeds: Arc<FeedStore>,
    add: Arc<AddProductCommand>,
    remove: Arc<RemoveProductCommand>,
}

#[uniffi::export]
impl CatalogSession {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        let bus = ChangeBus::default();
        let products = Arc::new(Inventory::default());
        let source = products.clone();
        let searches = SearchStore::with_reader(4, move |prefix| {
            Ok(source
                .0
                .lock()
                .unwrap()
                .rows
                .iter()
                .filter(|(_, name)| name.starts_with(&prefix))
                .map(|(_, name)| name.clone())
                .collect())
        });
        let source = products.clone();
        let feeds = FeedStore::with_reader(0, move |req| {
            let data = source.0.lock().unwrap();
            let rows = &data.rows;
            let start = rows.partition_point(|(id, _)| *id < req.anchor.unwrap_or(0));
            Ok(req.collect(
                rows[..start].iter().rev().map(|(id, _)| *id),
                rows[start..].iter().map(|(id, _)| *id),
            ))
        });
        searches.connect(&bus);
        feeds.connect(&bus);

        let add = AddProductCommand::new(&bus, products.clone());
        let remove = RemoveProductCommand::new(&bus, products);
        Arc::new(Self {
            searches,
            feeds,
            add,
            remove,
        })
    }
    pub fn searches(&self) -> Arc<SearchStore> {
        self.searches.clone()
    }
    pub fn feeds(&self) -> Arc<FeedStore> {
        self.feeds.clone()
    }
    pub fn add(&self) -> Arc<AddProductCommand> {
        self.add.clone()
    }
    pub fn remove(&self) -> Arc<RemoveProductCommand> {
        self.remove.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ferro_query_uniffi::command(writes = [Products])]
    fn validate(name: String) -> Result<String, WriteFailure> {
        if name.is_empty() {
            Err(WriteFailure::EmptyName)
        } else {
            Ok(name)
        }
    }

    #[test]
    fn writes_only_refresh_their_own_session_after_success() {
        let a = CatalogSession::new();
        let b = CatalogSession::new();
        let _a = a.searches.observe(String::new(), 0, false);
        let _b = b.searches.observe(String::new(), 0, false);
        assert!(a.searches.run_one() && b.searches.run_one());
        assert!(matches!(
            a.add.run_command(" ".into()),
            AddProductOutcome::Failed {
                reason: WriteFailure::EmptyName
            }
        ));
        assert!(!a.searches.run_one());
        assert!(matches!(
            a.add.run_command("Tea".into()),
            AddProductOutcome::Success { .. }
        ));
        assert!(a.searches.run_one());
        assert!(!b.searches.run_one());
        assert!(!a.add.allows_parallel());
        assert!(a.remove.allows_parallel());
        let command = ValidateCommand::new(&ChangeBus::default());
        assert!(matches!(
            command.run_command("Tea".into()),
            ValidateOutcome::Success { .. }
        ));
    }
}
