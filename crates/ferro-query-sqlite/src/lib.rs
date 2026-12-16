//! Bind one SQLite database to one Ferro Query session.
#![forbid(unsafe_code)]

use ferro_query::changes::{ChangeBus, Changes, ReadScope, Reads, Writes};
use ferro_sqlite::{Access, Cancellation, Checkpoint, Database, Error, Metrics, Result, Session};
use std::{
    any::TypeId,
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

/// Map physical SQLite tables to logical collection markers.
#[derive(Default)]
pub struct Tables(HashMap<String, HashSet<TypeId>>);
impl Tables {
    pub fn bind<T: 'static>(mut self, table: &str) -> Self {
        self.0
            .entry(table.to_ascii_lowercase())
            .or_default()
            .insert(TypeId::of::<T>());
        self
    }
    fn check(
        &self,
        tables: &std::collections::BTreeSet<String>,
        declared: &[TypeId],
        operation: &'static str,
    ) -> Result<()> {
        for table in tables {
            if !self
                .0
                .get(table)
                .is_some_and(|ids| declared.iter().any(|id| ids.contains(id)))
            {
                return Err(Error::Undeclared {
                    operation,
                    table: table.clone(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Dependency {
    tables: HashSet<String>,
    unknown: bool,
    next: u64,
    // Each snapshot can start at a different commit. Keep only distinct
    // writes since its registration, never a log of individual transactions.
    pending: HashMap<u64, HashSet<String>>,
}
type Dependencies = Mutex<HashMap<TypeId, Dependency>>;

struct Reading<'a> {
    db: &'a ReactiveDb,
    id: TypeId,
    ticket: u64,
    observed: Option<Access>,
}

impl<'a> Reading<'a> {
    fn start(db: &'a ReactiveDb, id: TypeId) -> Self {
        let mut deps = db.dependencies.lock().unwrap();
        let entry = deps.entry(id).or_default();
        entry.next += 1;
        entry.pending.insert(entry.next, HashSet::new());
        Self {
            db,
            id,
            ticket: entry.next,
            observed: None,
        }
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut all = self.db.dependencies.lock().unwrap();
        let entry = all.get_mut(&self.id).unwrap();
        // A batch that already invalidated this store covers every earlier
        // ticket. Still learn its tables for subsequent reads.
        let pending = entry.pending.remove(&self.ticket);
        let retry = if let Some(access) = self.observed.take() {
            let overlap = pending.is_some_and(|w| access.reads.iter().any(|t| w.contains(t)));
            entry.tables.extend(access.reads);
            overlap
        } else if let Some(writes) = pending {
            // Failed discovery needs at most one conservative wake. Do not
            // fire callbacks while unwinding a user panic.
            if writes.is_empty() || std::thread::panicking() {
                entry.unknown = true;
                false
            } else {
                true
            }
        } else {
            false
        };
        if retry {
            entry.pending.clear();
            entry.unknown = false;
            drop(all);
            let mut batch = Changes::default();
            batch.mark_type(self.id);
            self.db.bus.publish(batch);
        }
    }
}

pub struct ReactiveDb {
    db: Database,
    bus: ChangeBus,
    tables: Arc<Tables>,
    dependencies: Arc<Dependencies>,
}

impl ReactiveDb {
    pub fn new(db: Database, tables: Tables) -> Self {
        let bus = ChangeBus::with_capacity(db.readers());
        let tables = Arc::new(tables);
        let dependencies = Arc::new(Dependencies::default());
        let map = tables.clone();
        let tracked = dependencies.clone();
        let target = bus.clone();
        let db = db.on_commit(move |access| {
            let mut batch = Changes::default();
            for table in &access.writes {
                if let Some(ids) = map.0.get(table) {
                    for id in ids {
                        batch.mark_type(*id);
                    }
                } else if !map.0.is_empty() {
                    // Unknown trigger targets and unmapped writes
                    // must not silently miss a statically declared reader.
                    batch.mark_all();
                }
            }
            {
                let mut all = tracked.lock().unwrap();
                for (id, dep) in all.iter_mut() {
                    if dep.unknown
                        || batch.includes_type(*id)
                        || access.writes.iter().any(|table| dep.tables.contains(table))
                    {
                        dep.unknown = false;
                        dep.pending.clear();
                        batch.mark_type(*id);
                    } else {
                        for pending in dep.pending.values_mut() {
                            pending.extend(access.writes.iter().cloned());
                        }
                    }
                }
            }
            target.publish(batch);
        });
        Self {
            db,
            bus,
            tables,
            dependencies,
        }
    }
    pub fn bus(&self) -> &ChangeBus {
        &self.bus
    }
    /// Keep existing database().read() calls inside the tracked boundary.
    pub fn database(&self) -> &Self {
        self
    }
    pub fn write<T>(&self, write: impl FnOnce(&mut Session<'_>) -> Result<T>) -> Result<T> {
        self.db.write(write)
    }
    pub fn readers(&self) -> usize {
        self.db.readers()
    }
    pub fn metrics(&self) -> Metrics {
        self.db.metrics()
    }
    pub fn checkpoint(&self) -> Result<Checkpoint> {
        self.db.checkpoint()
    }

    /// Call after an external writer has committed, including another process.
    pub fn refresh_all(&self) {
        let mut batch = Changes::default();
        batch.mark_all();
        self.bus.publish(batch);
    }

    fn scope(&self) -> Result<Option<ReadScope>> {
        let scope = ReadScope::current();
        if scope.as_ref().is_some_and(|s| !s.connected_to(&self.bus)) {
            return Err(Error::Invalid(
                "connect the store to this database's bus before reading",
            ));
        }
        Ok(scope)
    }

    /// Generated stores supply identity and cancellation for the duration of
    /// the synchronous reader. Outside a store this is an ordinary snapshot.
    pub fn read<T>(&self, read: impl FnOnce(&Session<'_>) -> Result<T>) -> Result<T> {
        let Some(scope) = self.scope()? else {
            return self.db.read(read);
        };
        self.tracked(
            scope.store,
            Some(&Cancellation::from_flag(scope.cancellation)),
            read,
        )
    }

    pub fn read_cancellable<T>(
        &self,
        stop: &Cancellation,
        read: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        let Some(scope) = self.scope()? else {
            return self.db.read_cancellable(stop, read);
        };
        self.tracked(scope.store, Some(stop), read)
    }

    /// Select a marker for a manual observer. A generated reader always
    /// registers its own store, even when a helper supplies another marker.
    pub fn observe<C: 'static, T>(
        &self,
        read: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        if ReadScope::current().is_some() {
            return self.read(read);
        }
        self.tracked(TypeId::of::<C>(), None, read)
    }

    fn tracked<T>(
        &self,
        id: TypeId,
        stop: Option<&Cancellation>,
        read: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut guard = Reading::start(self, id);
        let run = |session: &Session<'_>| {
            let result = read(session);
            let access = session.access();
            // A mapper can fail after preparation revealed its source tables.
            // Keep those dependencies so unrelated writes cannot starve it.
            if result.is_ok() || !access.reads.is_empty() {
                guard.observed = Some(access);
            }
            result
        };
        let result = match stop {
            Some(stop) => self.db.read_cancellable(stop, run),
            None => self.db.read(run),
        };
        if matches!(result, Err(Error::Cancelled)) {
            guard.observed = Some(Access::default());
        }
        result
    }

    /// Validate a generated query's declared dependencies, including cached SQL.
    pub fn read_checked<Q: Reads + 'static, T>(
        &self,
        read: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        let run = |session: &Session<'_>| {
            let value = read(session)?;
            self.tables
                .check(&session.access().reads, &Q::reads(), "read")?;
            Ok(value)
        };
        let Some(scope) = self.scope()? else {
            return self.db.read(run);
        };
        if scope.store != TypeId::of::<Q>() {
            return Err(Error::Invalid(
                "checked read requires the current store type",
            ));
        }
        self.db
            .read_cancellable(&Cancellation::from_flag(scope.cancellation), run)
    }

    /// Validation precedes commit. A declaration error rolls the transaction back.
    pub fn write_checked<C: Writes, T>(
        &self,
        write: impl FnOnce(&mut Session<'_>) -> Result<T>,
    ) -> Result<T> {
        self.db.write(|session| {
            let value = write(session)?;
            self.tables
                .check(&session.access().writes, &C::writes(), "write")?;
            Ok(value)
        })
    }
}

use ferro_query::{paging::Request, window::Window};
use ferro_sqlite::rusqlite::{self, Params, Row, Rows};

fn stream<'a, T>(
    rows: &'a mut Rows<'_>,
    map: &'a impl Fn(&Row<'_>) -> rusqlite::Result<T>,
) -> impl Iterator<Item = rusqlite::Result<T>> + 'a {
    std::iter::from_fn(move || rows.next().transpose().map(|row| row.and_then(map)))
}

/// Read an indexed window without materializing either side. The first
/// SELECT yields rows strictly before the anchor in reverse display order.
/// The second yields the anchor and later rows in display order.
pub fn window<F, K: Clone, T>(
    session: &Session<'_>,
    request: &Request<F, K>,
    before: (&str, impl Params),
    from: (&str, impl Params),
    map: impl Fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Window<T>> {
    session.rows_pair(before, from, |left, right| {
        let mut left = stream(left, &map);
        let mut right = stream(right, &map);
        let failed = std::cell::Cell::new(None);
        let extract = |row: rusqlite::Result<T>| match row {
            Ok(value) => Some(value),
            Err(e) => {
                failed.set(Some(e));
                None
            }
        };
        let window = request.collect(
            left.by_ref().map_while(&extract),
            right.by_ref().map_while(extract),
        );
        match failed.take() {
            Some(e) => Err(e),
            None => Ok(window),
        }
    })
}
