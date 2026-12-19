//! One catalog per session. Reads and writes capture the same private data.
use crate::directory::{DirectoryRows, DirectoryStore, PrependCommand};
use crate::{Products, SearchStore, feed::FeedStore};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use whit_query::{changes::ChangeBus, paging::Request};

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum WriteFailure {
    EmptyName,
    Duplicate,
    Missing,
    Full,
}

impl whit_query::changes::Collection for Products {
    type Id = u32;
}

fn product_id(id: &u32) -> u32 {
    *id
}

#[whit_query_uniffi::query(Detail, reads = [Products], item = product_id)]
fn detail(id: u32) -> Result<String, WriteFailure> {
    Ok(format!("Product {id}"))
}

#[derive(uniffi::Record)]
pub struct Rename {
    pub id: u32,
    pub name: String,
}

fn renamed(input: &Rename) -> u32 {
    input.id
}

#[whit_query_uniffi::command(trace = crate::WhitTrace, writes = [Products], item = renamed, key = renamed)]
fn rename_product(products: &Inventory, input: Rename) -> Result<(), WriteFailure> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(WriteFailure::EmptyName);
    }
    let mut data = products.data.lock().unwrap();
    if data.rows.iter().any(|(id, n)| *id != input.id && n == name) {
        return Err(WriteFailure::Duplicate);
    }
    let row = data
        .rows
        .iter_mut()
        .find(|(id, _)| *id == input.id)
        .ok_or(WriteFailure::Missing)?;
    row.1 = name.to_owned();
    Ok(())
}

#[derive(Default)]
pub struct Inventory {
    pub(crate) data: Mutex<Contents>,
    pub(crate) reads: AtomicU64,
}

impl Inventory {
    pub(crate) fn demo() -> Self {
        Self {
            data: Mutex::new(Contents {
                next_id: 109999,
                rows: (100000..110000)
                    .map(|id| (id, format!("Product {id}")))
                    .collect(),
            }),
            reads: AtomicU64::new(0),
        }
    }
}

#[derive(Default)]
pub(crate) struct Contents {
    next_id: u32,
    pub(crate) rows: Vec<(u32, String)>,
}

#[whit_query_uniffi::command(writes = [Products], concurrency = reject)]
fn add_product(products: &Inventory, name: String) -> Result<String, WriteFailure> {
    let name = name.trim();
    if name.is_empty() {
        return Err(WriteFailure::EmptyName);
    }
    let mut data = products.data.lock().unwrap();
    if data.rows.iter().any(|(_, n)| n == name) {
        return Err(WriteFailure::Duplicate);
    }
    let id = data.next_id.checked_add(1).ok_or(WriteFailure::Full)?;
    data.next_id = id;
    data.rows.push((id, name.to_owned()));
    Ok(name.to_owned())
}

#[whit_query_uniffi::command(RemoveProduct, writes = [Products], concurrency = parallel)]
fn remove_product(products: &Inventory, name: String) -> Result<(), WriteFailure> {
    let mut data = products.data.lock().unwrap();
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
    products: Arc<Inventory>,
    directory: Arc<DirectoryStore>,
    prepend: Arc<PrependCommand>,
    details: Arc<DetailStore>,
    rename: Arc<RenameProductCommand>,
    searches: Arc<SearchStore>,
    feeds: Arc<FeedStore>,
    add: Arc<AddProductCommand>,
    remove: Arc<RemoveProductCommand>,
}

#[uniffi::export]
impl CatalogSession {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Self::build(Inventory::default())
    }
    #[uniffi::constructor]
    pub fn demo() -> Arc<Self> {
        Self::build(Inventory::demo())
    }

    pub fn directory(&self) -> Arc<DirectoryStore> {
        self.directory.clone()
    }
    pub fn prepend(&self) -> Arc<PrependCommand> {
        self.prepend.clone()
    }
    pub fn manual_window(&self, filter: String, anchor: Option<u32>) -> DirectoryRows {
        let window = self.products.read(Request {
            filter,
            anchor,
            limit: 250.try_into().unwrap(),
        });
        let anchor_exact = anchor.is_some_and(|key| {
            window
                .anchor_index
                .is_some_and(|i| window.items[i].id == key)
        });
        DirectoryRows {
            revision: self.source_reads(),
            items: window.items,
            has_before: window.has_before,
            has_after: window.has_after,
            anchor_index: window.anchor_index.map(|i| i as u32),
            anchor_exact,
        }
    }
    pub fn source_reads(&self) -> u64 {
        self.products.reads.load(Ordering::Relaxed)
    }
}

impl CatalogSession {
    fn build(inventory: Inventory) -> Arc<Self> {
        let bus = ChangeBus::default();
        let products = Arc::new(inventory);
        let source = products.clone();
        let directory = DirectoryStore::with_reader(0, move |req| Ok(source.read(req)));
        directory.connect(&bus);
        let prepend = PrependCommand::new(&bus, products.clone());
        let source = products.clone();
        let searches = SearchStore::with_reader(4, move |prefix| {
            Ok(source
                .data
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
            let data = source.data.lock().unwrap();
            let rows = &data.rows;
            let start = rows.partition_point(|(id, _)| *id < req.anchor.unwrap_or(0));
            Ok(req.collect(
                rows[..start].iter().rev().map(|(id, _)| *id),
                rows[start..].iter().map(|(id, _)| *id),
            ))
        });
        let source = products.clone();
        let details = DetailStore::with_reader(4, move |id| {
            let data = source.data.lock().unwrap();
            let index = data
                .rows
                .binary_search_by_key(&id, |row| row.0)
                .map_err(|_| WriteFailure::Missing)?;
            Ok(data.rows[index].1.clone())
        });
        details.connect(&bus);
        let rename = RenameProductCommand::new(&bus, products.clone());
        searches.connect(&bus);
        feeds.connect(&bus);

        let add = AddProductCommand::new(&bus, products.clone());
        let remove = RemoveProductCommand::new(&bus, products.clone());
        Arc::new(Self {
            products,
            directory,
            prepend,
            details,
            rename,
            searches,
            feeds,
            add,
            remove,
        })
    }
}

#[uniffi::export]
impl CatalogSession {
    pub fn details(&self) -> Arc<DetailStore> {
        self.details.clone()
    }
    pub fn rename(&self) -> Arc<RenameProductCommand> {
        self.rename.clone()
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

    #[test]
    fn item_write_refreshes_list_and_only_matching_details() {
        let session = CatalogSession::new();
        session.add.run_command("Tea".into());
        session.add.run_command("Water".into());
        let _list = session.searches.observe(String::new(), 0, false);
        let a = session.details.observe(1, 0, false);
        let b = session.details.observe(2, 0, false);
        assert!(session.searches.run_one());
        assert!(session.details.run_one() && session.details.run_one());
        session.details.take_changed();
        session.rename.run_command(Rename {
            id: 1,
            name: "Coffee".into(),
        });
        assert_eq!(session.details.take_changed(), vec![a.token()]);
        assert!(session.searches.run_one());
        assert!(session.details.run_one() && !session.details.run_one());
        assert!(
            matches!(a.snapshot(None).unwrap().payload, DetailPayload::Updated{value} if value == "Coffee")
        );
        session.details.take_changed();
        session.add.run_command("Milk".into());
        assert_eq!(session.details.take_changed().len(), 2);
        drop(b);
    }

    #[whit_query_uniffi::command(writes = [Products])]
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

    fn draft_key(id: &u32) -> u32 {
        *id
    }

    #[whit_query_uniffi::command(writes = [Products], key = draft_key, lanes = u32, concurrency = reject)]
    fn probe(id: u32) -> Result<u32, WriteFailure> {
        Ok(id)
    }

    /// Not exported, so neither the input nor the error needs a UniFFI type.
    #[derive(Debug, PartialEq)]
    struct Stale(&'static str);

    #[derive(Default)]
    struct Drafts {
        probe: std::sync::OnceLock<Arc<ProbeCommand>>,
    }

    #[whit_query_uniffi::command(writes = [Products], key = draft_key, lanes = u32, export = false)]
    fn post(drafts: &Drafts, id: u32) -> Result<u32, Stale> {
        match drafts.probe.get().unwrap().run_command(id) {
            ProbeOutcome::Busy => Err(Stale("busy")),
            _ => Ok(id),
        }
    }

    #[test]
    fn commands_built_on_the_same_lanes_share_each_key() {
        let bus = ChangeBus::default();
        let lanes = whit_query::command::Lanes::default();
        let drafts = Arc::new(Drafts::default());
        let probe = ProbeCommand::new(&bus, &lanes);
        drafts.probe.set(probe.clone()).ok().unwrap();
        let post = PostCommand::new(&bus, &lanes, drafts);
        assert!(matches!(
            post.run_command(1),
            PostOutcome::Failed {
                reason: Stale("busy")
            }
        ));
        assert!(matches!(
            probe.run_command(1),
            ProbeOutcome::Success { value: 1 }
        ));
    }
}
