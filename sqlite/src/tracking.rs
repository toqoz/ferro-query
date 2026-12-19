use crate::{Error, Result};
use rusqlite::{
    Connection, Params, Row, Statement,
    hooks::{AuthAction, AuthContext, Authorization},
};
use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};

/// A conservative set of tables accessed, including trigger programs.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Access {
    pub reads: BTreeSet<String>,
    pub writes: BTreeSet<String>,
}
impl Access {
    fn merge(&mut self, other: &Access) {
        self.reads.extend(other.reads.iter().cloned());
        self.writes.extend(other.writes.iter().cloned());
    }

    pub fn verify(&self, reads: &[&str], writes: &[&str]) -> Result<()> {
        for (operation, actual, declared) in [
            ("read", &self.reads, reads),
            ("write", &self.writes, writes),
        ] {
            for table in actual {
                if !declared.iter().any(|s| s.eq_ignore_ascii_case(table)) {
                    return Err(Error::Undeclared {
                        operation,
                        table: table.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Trace {
    active: Option<Access>,
    cache: HashMap<String, Access>,
    shadows: HashMap<String, String>,
    migration: bool,
}

fn shadow_tables(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare("PRAGMA main.table_list")?;
    let mut tables = stmt.query([])?;
    let mut shadows = HashMap::new();
    while let Some(row) = tables.next()? {
        if row.get::<_, String>("type")? == "shadow" {
            // SQLite's bundled modules use <virtual table>_<suffix>. Check
            // the shadow flag first so ordinary tables keep their identity.
            let name = row.get::<_, String>("name")?.to_ascii_lowercase();
            if let Some((parent, _)) = name.rsplit_once('_') {
                let parent = parent.to_owned();
                shadows.insert(name, parent);
            }
        }
    }
    Ok(shadows)
}

impl Trace {
    fn record(&mut self, ctx: AuthContext<'_>) -> Authorization {
        use AuthAction::*;
        if self.migration
            && matches!(
                ctx.action,
                Transaction { .. }
                    | Savepoint { .. }
                    | Attach { .. }
                    | Detach { .. }
                    | Pragma {
                        pragma_value: Some(_),
                        ..
                    }
            )
        {
            return Authorization::Deny;
        }
        let Some(access) = self.active.as_mut() else {
            return Authorization::Allow;
        };
        let table = |name: &str| {
            let name = name.to_ascii_lowercase();
            self.shadows.get(&name).cloned().unwrap_or(name)
        };
        match ctx.action {
            Read { table_name, .. } => {
                access.reads.insert(table(table_name));
            }
            Insert { table_name } | Delete { table_name } | Update { table_name, .. } => {
                access.writes.insert(table(table_name));
            }
            Select | Function { .. } | Recursive => {}
            // FTS5 consults these during initialization.
            Pragma {
                pragma_name: "data_version" | "page_size",
                pragma_value: None,
            } => {}
            // The owner controls the transaction, schema and connection settings.
            _ => return Authorization::Deny,
        }
        Authorization::Allow
    }
}

pub(crate) struct Worker {
    pub conn: Connection,
    trace: Arc<Mutex<Trace>>,
    capacity: usize,
}

impl Worker {
    pub fn new(conn: Connection, capacity: usize) -> Result<Self> {
        let shadows = shadow_tables(&conn)?;
        Self::install(
            conn,
            capacity,
            Trace {
                shadows,
                ..Trace::default()
            },
        )
    }

    pub fn for_migrations(conn: Connection, capacity: usize) -> Result<Self> {
        Self::install(conn, capacity, Trace::default())
    }

    fn install(mut conn: Connection, capacity: usize, initial: Trace) -> Result<Self> {
        let trace = Arc::new(Mutex::new(initial));
        let log = trace.clone();
        conn.authorizer(Some(move |ctx: AuthContext<'_>| {
            log.lock().unwrap().record(ctx)
        }))?;
        conn.set_prepared_statement_cache_capacity(capacity);
        Ok(Self {
            conn,
            trace,
            capacity,
        })
    }

    pub fn migrate_batch(&self, script: &str) -> Result<()> {
        self.trace.lock().unwrap().migration = true;
        let result = self.conn.execute_batch(script);
        let mut trace = self.trace.lock().unwrap();
        trace.migration = false;
        self.conn.flush_prepared_statement_cache();
        trace.cache.clear();
        result.map_err(Error::from)
    }

    pub fn session(&self) -> Session<'_> {
        Session {
            worker: self,
            access: RefCell::default(),
            signals: RefCell::default(),
            failed: Cell::new(false),
        }
    }
}

/// One database transaction. Row mappers must not re-enter the same session.
pub struct Session<'a> {
    worker: &'a Worker,
    access: RefCell<Access>,
    signals: RefCell<Vec<TypeId>>,
    failed: Cell<bool>,
}

struct Execution<'a>(&'a Session<'a>);
impl Drop for Execution<'_> {
    fn drop(&mut self) {
        let mut trace = self.0.worker.trace.lock().unwrap();
        if trace.active.take().is_some() {
            // An unwinding mapper can return an unrecorded statement to rusqlite.
            self.0.worker.conn.flush_prepared_statement_cache();
            trace.cache.clear();
            self.0.failed.set(true);
        }
    }
}

// Keep SQL and bindings out of both the span and its metadata. Only
// materialized results expose a count. Never step a cursor for diagnostics.
macro_rules! statement_span {
    ($name:literal, $work:expr $(, $field:literal, $count:expr)?) => {{
        #[cfg(feature = "tracing")]
        let mut span = crate::diagnostics::Operation::enter(tracing::debug_span!(
            target: "whit_sqlite", $name, otel.status_code = tracing::field::Empty, outcome = tracing::field::Empty
            $(, $field = tracing::field::Empty)?
        ));
        let result = $work;
        #[cfg(feature = "tracing")]
        {
            span.finish(&result);
            $(if let Ok(value) = &result {
                span.count($field, ($count)(value));
            })?
        }
        result
    }};
}

impl Session<'_> {
    pub fn access(&self) -> Access {
        self.access.borrow().clone()
    }

    /// Request the [`Database::on_signal`](crate::Database::on_signal)
    /// handlers for `T` once this write commits. Repeated requests in one
    /// transaction coalesce into a single call. A rollback, including a
    /// rolled-back savepoint, discards the request. Read transactions,
    /// migrations and connections without handlers ignore it.
    pub fn signal<T: 'static>(&self) {
        let id = TypeId::of::<T>();
        let mut signals = self.signals.borrow_mut();
        if !signals.contains(&id) {
            signals.push(id);
        }
    }

    pub(crate) fn take_signals(&self) -> Vec<TypeId> {
        self.signals.take()
    }
    pub(crate) fn check(&self) -> Result<()> {
        if self.failed.get() || self.worker.conn.is_autocommit() {
            return Err(Error::Invalid(
                "transaction aborted or an SQL error was suppressed",
            ));
        }
        Ok(())
    }

    fn statement<T>(
        &self,
        sql: &str,
        run: impl FnOnce(&mut Statement<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        self.statements(&[sql], |stmts| run(&mut stmts[0]))
    }

    fn statements<T>(
        &self,
        keys: &[&str],
        run: impl FnOnce(&mut [rusqlite::CachedStatement<'_>]) -> rusqlite::Result<T>,
    ) -> Result<T> {
        self.check()?;
        let worker = self.worker;
        let connection = &worker.conn;
        {
            let mut trace = worker.trace.lock().unwrap();
            if trace.active.is_some() {
                return Err(Error::Invalid("recursive statement execution"));
            }
            let misses = keys
                .iter()
                .filter(|sql| !trace.cache.contains_key(sql.trim()))
                .count();
            if trace.cache.len() + misses > worker.capacity {
                connection.flush_prepared_statement_cache();
                trace.cache.clear();
            }
            trace.active = Some(Access::default());
        }
        let _guard = Execution(self);
        let result = (|| {
            let mut statements = Vec::with_capacity(keys.len());
            for key in keys {
                let sql = key.trim();
                let stmt = connection.prepare_cached(sql)?;
                let mut trace = worker.trace.lock().unwrap();
                let compiled = trace.active.replace(Access::default()).unwrap();
                if let Some(plan) = trace.cache.get_mut(sql) {
                    plan.merge(&compiled);
                    self.access.borrow_mut().merge(plan);
                } else {
                    self.access.borrow_mut().merge(&compiled);
                    trace.cache.insert(sql.to_owned(), compiled);
                }
                statements.push(stmt);
            }
            run(&mut statements)
        })();
        let mut trace = worker.trace.lock().unwrap();
        let late = trace.active.take().unwrap();
        // A schema change or a bound LIKE pattern can trigger a recompile
        // during step. Include the new tables now and on subsequent cache hits.
        if !late.reads.is_empty() || !late.writes.is_empty() {
            self.access.borrow_mut().merge(&late);
            for key in keys {
                if let Some(plan) = trace.cache.get_mut(key.trim()) {
                    plan.merge(&late);
                }
            }
        }
        if result.is_err() {
            self.failed.set(true);
        }
        result.map_err(Error::from)
    }

    /// Two lazy result sets from one transaction. Each SQL string is a
    /// single SELECT with its own parameters and dependency metadata.
    pub fn rows_pair<T>(
        &self,
        left: (&str, impl Params),
        right: (&str, impl Params),
        read: impl FnOnce(&mut rusqlite::Rows<'_>, &mut rusqlite::Rows<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        statement_span!(
            "sqlite.rows_pair",
            self.statements(&[left.0, right.0], |stmts| {
                let (a, b) = stmts.split_at_mut(1);
                if !a[0].readonly() || !b[0].readonly() {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                let mut before = a[0].query(left.1)?;
                let mut after = b[0].query(right.1)?;
                read(&mut before, &mut after)
            })
        )
    }

    pub fn execute(&self, sql: &str, params: impl Params) -> Result<usize> {
        statement_span!(
            "sqlite.execute",
            self.statement(sql, |s| s.execute(params)),
            "affected_rows",
            |n: &usize| *n
        )
    }

    pub fn query<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        statement_span!(
            "sqlite.query",
            self.statement(sql, |s| s.query_map(params, map)?.collect()),
            "returned_rows",
            Vec::len
        )
    }

    pub fn one<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        statement_span!(
            "sqlite.one",
            self.statement(sql, |s| s.query_one(params, map)),
            "returned_rows",
            |_| 1
        )
    }

    pub fn optional<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        use rusqlite::OptionalExtension;
        statement_span!(
            "sqlite.optional",
            self.statement(sql, |s| s.query_one(params, map).optional()),
            "returned_rows",
            |v: &Option<T>| usize::from(v.is_some())
        )
    }

    /// Stream rows without allocating an intermediate vector.
    pub fn rows<T>(
        &self,
        sql: &str,
        params: impl Params,
        read: impl FnOnce(&mut rusqlite::Rows<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        statement_span!(
            "sqlite.rows",
            self.statement(sql, |s| read(&mut s.query(params)?))
        )
    }

    /// Reads inside a rolled-back scope still count as dependencies.
    pub fn savepoint<T>(&mut self, f: impl FnOnce(&mut Session<'_>) -> Result<T>) -> Result<T> {
        self.check()?;
        let conn = &self.worker.conn;
        conn.execute_batch("SAVEPOINT whit_scope")?;
        // If a panic is caught by the caller, the outer commit must still fail.
        self.failed.set(true);
        let mut nested = self.worker.session();
        let result = f(&mut nested).and_then(|v| nested.check().map(|()| v));
        let mut access = nested.access();
        if result.is_err() {
            conn.execute_batch("ROLLBACK TO whit_scope")?;
            access.writes.clear();
        } else {
            for id in nested.take_signals() {
                let mut signals = self.signals.borrow_mut();
                if !signals.contains(&id) {
                    signals.push(id);
                }
            }
        }
        conn.execute_batch("RELEASE whit_scope")?;
        self.access.borrow_mut().merge(&access);
        self.failed.set(false);
        result
    }
}
