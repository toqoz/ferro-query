//! Bind one SQLite database to one Ferro Query session.
#![forbid(unsafe_code)]

use ferro_query::changes::{ChangeBus, Changes, Reads, Writes};
use ferro_sqlite::{Access, Database, Error, Result, Session};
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
    active: usize,
    tables: HashSet<String>,
    unknown: bool,
}
type Dependencies = Mutex<HashMap<TypeId, Dependency>>;

struct Reading<'a> {
    dependencies: &'a Dependencies,
    id: TypeId,
    observed: Option<Access>,
}
impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut all = self.dependencies.lock().unwrap();
        let entry = all.get_mut(&self.id).unwrap();
        entry.active -= 1;
        if let Some(access) = self.observed.take() {
            entry.tables.extend(access.reads);
        } else {
            entry.unknown = true;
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
                    // Unknown trigger targets and virtual-table shadow writes
                    // must not silently miss a statically declared reader.
                    batch.mark_all();
                }
            }
            {
                let all = tracked.lock().unwrap();
                for (id, dep) in all.iter() {
                    if dep.unknown
                        || dep.active > 0
                        || access.writes.iter().any(|table| dep.tables.contains(table))
                    {
                        batch.mark_type(*id);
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
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Call after an external writer has committed, including another process.
    pub fn refresh_all(&self) {
        let mut batch = Changes::default();
        batch.mark_all();
        self.bus.publish(batch);
    }

    /// Accumulate the union of read tables across keys of one logical collection.
    /// Register before the read transaction starts so a racing commit wakes it.
    pub fn observe<C: 'static, T>(
        &self,
        read: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        let id = TypeId::of::<C>();
        self.dependencies
            .lock()
            .unwrap()
            .entry(id)
            .or_default()
            .active += 1;
        let mut guard = Reading {
            dependencies: &self.dependencies,
            id,
            observed: None,
        };
        let (value, access) = self.db.read(|session| {
            let value = read(session)?;
            Ok((value, session.access()))
        })?;
        guard.observed = Some(access);
        Ok(value)
    }

    /// Validate a generated query's declared dependencies, including cached SQL.
    pub fn read_checked<Q: Reads, T>(
        &self,
        read: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        self.db.read(|session| {
            let value = read(session)?;
            self.tables
                .check(&session.access().reads, &Q::reads(), "read")?;
            Ok(value)
        })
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
