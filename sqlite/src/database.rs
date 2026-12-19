use crate::{Access, Error, ForeignKeyViolation, Result, Session, tracking::Worker};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, config::DbConfig};
use std::{
    any::TypeId,
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub readers: usize,
    pub statement_capacity: usize,
    pub busy_timeout: Duration,
    pub autocheckpoint_pages: u32,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            readers: 4,
            statement_capacity: 64,
            busy_timeout: Duration::from_secs(2),
            autocheckpoint_pages: 1000,
        }
    }
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    /// Share a cancellation flag with the task that owns this read.
    pub fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self(flag)
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Metrics {
    pub reads: u64,
    pub commits: u64,
    pub last_read: Duration,
    pub last_wait: Duration,
}
#[derive(Debug)]
pub struct Checkpoint {
    pub busy: bool,
    pub log_frames: i64,
    pub written_frames: i64,
}

struct Progress<'a> {
    worker: &'a mut Worker,
    installed: bool,
}
impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if self.installed {
            let _ = self.worker.conn.progress_handler(0, None::<fn() -> bool>);
        }
    }
}

struct Pool {
    idle: Mutex<Idle>,
    ready: Condvar,
}
struct Idle {
    workers: Vec<Worker>,
    leased: usize,
    closed: bool,
}
struct Lease<'a> {
    pool: &'a Pool,
    worker: Option<Worker>,
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let worker = self.worker.take().unwrap();
        let mut idle = self.pool.idle.lock().unwrap();
        idle.leased -= 1;
        if idle.closed {
            // `Database::close` waits until every leased reader is closed.
            drop(worker);
            self.pool.ready.notify_all();
        } else {
            idle.workers.push(worker);
            self.pool.ready.notify_one();
        }
    }
}
impl Pool {
    fn take(&self, stop: Option<&Cancellation>) -> Result<Lease<'_>> {
        let mut idle = self.idle.lock().unwrap();
        loop {
            if idle.closed {
                return Err(Error::Closed);
            }
            if stop.is_some_and(Cancellation::cancelled) {
                return Err(Error::Cancelled);
            }
            if let Some(worker) = idle.workers.pop() {
                idle.leased += 1;
                return Ok(Lease {
                    pool: self,
                    worker: Some(worker),
                });
            }
            idle = if stop.is_some() {
                self.ready
                    .wait_timeout(idle, Duration::from_millis(25))
                    .unwrap()
                    .0
            } else {
                self.ready.wait(idle).unwrap()
            };
        }
    }

    /// Reject new leases, close idle readers and wait for leased ones.
    fn close(&self) {
        let mut idle = self.idle.lock().unwrap();
        idle.closed = true;
        idle.workers.clear();
        self.ready.notify_all();
        while idle.leased > 0 {
            idle = self.ready.wait(idle).unwrap();
        }
    }
}

/// Canonical paths of the files open in this process.
static OPEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Removes its path from [`OPEN`] when dropped.
struct Registration(PathBuf);
impl Registration {
    fn acquire(path: &Path) -> Result<Self> {
        let key = canonical(path);
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        if open.contains(&key) {
            return Err(Error::AlreadyOpen(key));
        }
        open.push(key.clone());
        Ok(Self(key))
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|p| p != &self.0);
    }
}

/// Resolve symlinks and relative components so two spellings of one file
/// compare equal. The file itself may not exist yet.
fn canonical(path: &Path) -> PathBuf {
    if let Ok(path) = std::fs::canonicalize(path) {
        return path;
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    match (absolute.parent(), absolute.file_name()) {
        (Some(dir), Some(name)) => std::fs::canonicalize(dir)
            .map(|dir| dir.join(name))
            .unwrap_or(absolute),
        _ => absolute,
    }
}

thread_local! { static ACTIVE:RefCell<HashSet<u64>>=RefCell::default(); }
struct Active(u64);
impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.with(|set| set.borrow_mut().remove(&self.0));
    }
}
static NEXT: AtomicU64 = AtomicU64::new(1);

type Handler = Box<dyn Fn(&Access) + Send + Sync>;
type SignalHandler = (TypeId, Box<dyn Fn() + Send + Sync>);
/// One instance per file in a process. Opening a file that is already open
/// returns [`Error::AlreadyOpen`] until [`Database::close`] or drop.
/// Commit and signal handlers run after releasing the writer.
pub struct Database {
    id: u64,
    writer: Mutex<Option<Worker>>,
    pool: Pool,
    config: Config,
    metrics: Mutex<Metrics>,
    handlers: Vec<Handler>,
    signals: Vec<SignalHandler>,
    // Dropped last, after every connection above has closed.
    registration: Mutex<Option<Registration>>,
}

/// Identifies the connection passed to the setup hook in [`Database::open_with`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectionRole {
    Writer,
    Reader,
}

/// One append-only schema version. SQL supports DDL and multiple statements.
/// Rust callbacks use the ordinary session API for data transformations.
pub enum Migration<'a> {
    Sql(&'a str),
    Rust(&'a dyn Fn(&mut Session<'_>) -> Result<()>),
}

fn configure(
    conn: &Connection,
    config: Config,
    role: ConnectionRole,
    setup: &mut impl FnMut(&Connection, ConnectionRole) -> Result<()>,
) -> Result<()> {
    conn.busy_timeout(config.busy_timeout)?;
    setup(conn, role)?;
    if !conn.is_autocommit() {
        return Err(Error::Invalid("connection setup left a transaction open"));
    }
    // Untracked statements prepared by the setup hook must never be reused.
    conn.flush_prepared_statement_cache();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true)?;
    Ok(())
}

fn apply_step(worker: &Worker, step: &Migration<'_>, version: usize) -> Result<()> {
    match step {
        Migration::Sql(sql) => worker.migrate_batch(sql)?,
        Migration::Rust(apply) => {
            let mut session = worker.session();
            apply(&mut session)?;
            session.check()?;
        }
    }
    if worker.conn.is_autocommit() {
        return Err(Error::Invalid("migration ended its transaction"));
    }
    worker
        .conn
        .pragma_update(None, "user_version", version as i64)?;
    Ok(())
}

fn check_foreign_keys(conn: &Connection, from: usize, to: usize) -> Result<()> {
    let mut check = conn.prepare("PRAGMA main.foreign_key_check")?;
    let mut rows = check.query([])?;
    // Stream the full result, retaining only one example and a count per
    // constraint. Constraint numbers are local to each child table.
    let mut groups = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let key = (row.get::<_, String>(0)?, row.get::<_, i64>(3)?);
        let (_, _, count) = groups
            .entry(key)
            .or_insert((row.get(2)?, row.get(1)?, 0_u64));
        *count += 1;
    }
    if groups.is_empty() {
        return Ok(());
    }
    let violations = groups
        .into_iter()
        .map(
            |((table, constraint), (parent, rowid, count))| ForeignKeyViolation {
                table,
                parent,
                constraint,
                count,
                rowid,
            },
        )
        .collect();
    Err(Error::ForeignKeyViolations {
        from,
        to,
        violations,
    })
}

fn migrate(conn: Connection, capacity: usize, migrations: &[Migration<'_>]) -> Result<Connection> {
    // DROP TABLE can run cascading deletes when rebuilding a parent. Disable
    // enforcement outside the transaction, then check the final schema once.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, false)?;
    let worker = Worker::for_migrations(conn, capacity)?;
    let tx = Transaction::new_unchecked(&worker.conn, TransactionBehavior::Immediate)?;
    let version = tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? as usize;
    if version > migrations.len() {
        return Err(Error::Invalid("database is newer than supplied migrations"));
    }
    for (index, step) in migrations.iter().enumerate().skip(version) {
        let target = index + 1;
        apply_step(&worker, step, target).map_err(|source| Error::MigrationFailed {
            version: target,
            source: Box::new(source),
        })?;
    }
    if version < migrations.len() {
        check_foreign_keys(&tx, version, migrations.len())?;
    }
    tx.commit()?;
    // Errors above drop the connection. Only return a fully configured writer.
    let conn = worker.conn;
    conn.flush_prepared_statement_cache();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true)?;
    Ok(conn)
}

impl Database {
    /// Run append-only SQL migrations with the same foreign key checks as
    /// [`Self::open_with`]. An empty slice leaves the schema and version untouched.
    pub fn open(path: impl AsRef<Path>, config: Config, migrations: &[&str]) -> Result<Self> {
        let steps: Vec<_> = migrations.iter().copied().map(Migration::Sql).collect();
        Self::open_with(path, config, &steps, |_, _| Ok(()))
    }

    /// Configure the writer before migrations and each reader before use.
    /// Use the trusted setup hook for functions, collations and connection
    /// settings. Leave schema changes to migrations and keep autocommit on.
    /// A reader setup failure closes the database after migrations commit.
    ///
    /// All pending versions run in one transaction with foreign key actions
    /// disabled. Explicitly repair child rows during data transformations.
    /// The final schema must pass `foreign_key_check` before commit.
    pub fn open_with(
        path: impl AsRef<Path>,
        config: Config,
        migrations: &[Migration<'_>],
        mut setup: impl FnMut(&Connection, ConnectionRole) -> Result<()>,
    ) -> Result<Self> {
        let path = path.as_ref();
        if config.readers == 0
            || config.statement_capacity == 0
            || config.busy_timeout.as_millis() > i32::MAX as u128
            || path.as_os_str().is_empty()
            || path == Path::new(":memory:")
        {
            return Err(Error::Invalid(
                "expected a file, nonzero readers and cache, and a valid timeout",
            ));
        }
        // Held from before the first connection opens. Errors below release it.
        let registration = Registration::acquire(path)?;
        let mut writer = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure(&writer, config, ConnectionRole::Writer, &mut setup)?;
        let mode: String = writer.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Invalid("WAL is unavailable"));
        }
        writer.query_row(
            &format!("PRAGMA wal_autocheckpoint={}", config.autocheckpoint_pages),
            [],
            |_| Ok(()),
        )?;
        if !migrations.is_empty() {
            writer = migrate(writer, config.statement_capacity, migrations)?;
        }
        let mut readers = Vec::new();
        for _ in 0..config.readers {
            let reader = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            configure(&reader, config, ConnectionRole::Reader, &mut setup)?;
            reader.pragma_update(None, "query_only", true)?;
            readers.push(Worker::new(reader, config.statement_capacity)?);
        }
        Ok(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            writer: Mutex::new(Some(Worker::new(writer, config.statement_capacity)?)),
            config,
            metrics: Mutex::default(),
            handlers: Vec::new(),
            signals: Vec::new(),
            pool: Pool {
                idle: Mutex::new(Idle {
                    workers: readers,
                    leased: 0,
                    closed: false,
                }),
                ready: Condvar::new(),
            },
            registration: Mutex::new(Some(registration)),
        })
    }

    pub fn on_commit(mut self, handler: impl Fn(&Access) + Send + Sync + 'static) -> Self {
        self.handlers.push(Box::new(handler));
        self
    }
    /// Run `handler` once after each committed write that called
    /// [`Session::signal`] for `T`, after the commit handlers. Handlers for
    /// different types run in the order the transaction first signalled them.
    /// Keep handlers short and non-panicking, as with commit handlers.
    pub fn on_signal<T: 'static>(mut self, handler: impl Fn() + Send + Sync + 'static) -> Self {
        self.signals.push((TypeId::of::<T>(), Box::new(handler)));
        self
    }
    pub fn readers(&self) -> usize {
        self.config.readers
    }
    pub fn metrics(&self) -> Metrics {
        *self.metrics.lock().unwrap()
    }
    fn enter(&self) -> Result<Active> {
        if ACTIVE.with(|set| set.borrow_mut().insert(self.id)) {
            Ok(Active(self.id))
        } else {
            Err(Error::Invalid(
                "use the current session or a savepoint for nested access",
            ))
        }
    }

    pub fn read<T>(&self, f: impl FnOnce(&Session<'_>) -> Result<T>) -> Result<T> {
        self.read_inner(None, f)
    }

    pub fn read_cancellable<T>(
        &self,
        stop: &Cancellation,
        f: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        self.read_inner(Some(stop), f)
    }

    fn read_inner<T>(
        &self,
        stop: Option<&Cancellation>,
        f: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        #[cfg(feature = "tracing")]
        let mut span = crate::diagnostics::Operation::enter(tracing::info_span!(
            target: "whit_sqlite", "sqlite.read", db.system.name = "sqlite",
            wait_us = tracing::field::Empty, otel.status_code = tracing::field::Empty,
            outcome = tracing::field::Empty
        ));
        let result = self.read_transaction(
            #[cfg(feature = "tracing")]
            &mut span,
            stop,
            f,
        );
        #[cfg(feature = "tracing")]
        span.finish(&result);
        result
    }

    fn read_transaction<T>(
        &self,
        #[cfg(feature = "tracing")] span: &mut crate::diagnostics::Operation,
        stop: Option<&Cancellation>,
        f: impl FnOnce(&Session<'_>) -> Result<T>,
    ) -> Result<T> {
        let _active = self.enter()?;
        let start = Instant::now();
        let lease = self.pool.take(stop);
        #[cfg(feature = "tracing")]
        span.waited(start.elapsed());
        let mut lease = lease?;
        let acquired = Instant::now();
        let worker = lease.worker.as_mut().unwrap();
        let mut progress = Progress {
            worker,
            installed: false,
        };
        if let Some(flag) = stop.cloned() {
            progress
                .worker
                .conn
                .progress_handler(1000, Some(move || flag.cancelled()))?;
            progress.installed = true;
        }
        let worker = &*progress.worker;
        let result = (|| {
            let tx = Transaction::new_unchecked(&worker.conn, TransactionBehavior::Deferred)?;
            let session = worker.session();
            let value = f(&session)?;
            session.check()?;
            tx.commit()?;
            Ok(value)
        })();
        drop(progress);
        let mut m = self.metrics.lock().unwrap();
        m.reads += 1;
        m.last_wait = acquired - start;
        m.last_read = acquired.elapsed();
        if stop.is_some_and(Cancellation::cancelled) {
            Err(Error::Cancelled)
        } else {
            result
        }
    }

    pub fn write<T>(&self, f: impl FnOnce(&mut Session<'_>) -> Result<T>) -> Result<T> {
        #[cfg(feature = "tracing")]
        let mut span = crate::diagnostics::Operation::enter(tracing::info_span!(
            target: "whit_sqlite", "sqlite.write", db.system.name = "sqlite",
            wait_us = tracing::field::Empty, otel.status_code = tracing::field::Empty,
            outcome = tracing::field::Empty
        ));
        let result = self.write_transaction(
            #[cfg(feature = "tracing")]
            &mut span,
            f,
        );
        #[cfg(feature = "tracing")]
        span.finish(&result);
        result
    }

    fn write_transaction<T>(
        &self,
        #[cfg(feature = "tracing")] span: &mut crate::diagnostics::Operation,
        f: impl FnOnce(&mut Session<'_>) -> Result<T>,
    ) -> Result<T> {
        let (value, access, signals) = {
            let _active = self.enter()?;
            #[cfg(feature = "tracing")]
            let start = Instant::now();
            let guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(feature = "tracing")]
            span.waited(start.elapsed());
            let worker = guard.as_ref().ok_or(Error::Closed)?;
            let tx = Transaction::new_unchecked(&worker.conn, TransactionBehavior::Immediate)?;
            let mut session = worker.session();
            let before = worker.conn.total_changes();
            let value = f(&mut session)?;
            session.check()?;
            let mut access = session.access();
            if worker.conn.total_changes() == before {
                access.writes.clear();
            }
            let signals = session.take_signals();
            tx.commit()?;
            self.metrics.lock().unwrap().commits += 1;
            (value, access, signals)
        };
        if !access.writes.is_empty() {
            for handler in &self.handlers {
                handler(&access);
            }
        }
        for id in signals {
            for (_, handler) in self.signals.iter().filter(|(t, _)| *t == id) {
                handler();
            }
        }
        Ok(value)
    }

    pub fn checkpoint(&self) -> Result<Checkpoint> {
        let _active = self.enter()?;
        let guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let worker = guard.as_ref().ok_or(Error::Closed)?;
        Ok(worker
            .conn
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok(Checkpoint {
                    busy: r.get(0)?,
                    log_frames: r.get(1)?,
                    written_frames: r.get(2)?,
                })
            })?)
    }

    /// Close every connection and allow the file to be opened again in this
    /// process. Waits for reads and the write already in progress on other
    /// threads. Later calls return [`Error::Closed`]. Closing twice is a no-op.
    /// Dropping the database has the same effect, but bindings with garbage
    /// collected handles should close explicitly before reopening.
    pub fn close(&self) -> Result<()> {
        let _active = self.enter()?;
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if writer.take().is_none() {
            return Ok(());
        }
        drop(writer);
        self.pool.close();
        self.registration
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        Ok(())
    }
}
