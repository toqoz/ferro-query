use crate::{Access, Error, Result, Session, tracking::Worker};
use rusqlite::{
    Connection, OpenFlags, Transaction, TransactionBehavior,
    hooks::{AuthAction, AuthContext, Authorization},
};
use std::{
    cell::RefCell,
    collections::HashSet,
    path::Path,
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
    idle: Mutex<Vec<Worker>>,
    ready: Condvar,
}
struct Lease<'a> {
    pool: &'a Pool,
    worker: Option<Worker>,
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.pool
            .idle
            .lock()
            .unwrap()
            .push(self.worker.take().unwrap());
        self.pool.ready.notify_one();
    }
}
impl Pool {
    fn take(&self, stop: Option<&Cancellation>) -> Result<Lease<'_>> {
        let mut idle = self.idle.lock().unwrap();
        loop {
            if stop.is_some_and(Cancellation::cancelled) {
                return Err(Error::Cancelled);
            }
            if let Some(worker) = idle.pop() {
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
/// One file per instance. Commit handlers run after releasing the writer.
pub struct Database {
    id: u64,
    writer: Mutex<Worker>,
    pool: Pool,
    config: Config,
    metrics: Mutex<Metrics>,
    handlers: Vec<Handler>,
}

fn configure(conn: &Connection, config: Config) -> Result<()> {
    conn.busy_timeout(config.busy_timeout)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

fn migrate(conn: &mut Connection, scripts: &[&str]) -> Result<()> {
    let applying = Arc::new(AtomicBool::new(false));
    let gate = applying.clone();
    conn.authorizer(Some(move |ctx: AuthContext<'_>| {
        if gate.load(Ordering::Relaxed)
            && matches!(
                ctx.action,
                AuthAction::Transaction { .. }
                    | AuthAction::Savepoint { .. }
                    | AuthAction::Attach { .. }
                    | AuthAction::Detach { .. }
                    | AuthAction::Pragma {
                        pragma_value: Some(_),
                        ..
                    }
            )
        {
            Authorization::Deny
        } else {
            Authorization::Allow
        }
    }))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? as usize;
    if version > scripts.len() {
        return Err(Error::Invalid("database is newer than supplied migrations"));
    }
    for (index, script) in scripts.iter().enumerate().skip(version) {
        applying.store(true, Ordering::Relaxed);
        tx.execute_batch(script)?;
        applying.store(false, Ordering::Relaxed);
        if tx.is_autocommit() {
            return Err(Error::Invalid("migration ended its transaction"));
        }
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
    }
    tx.commit()?;
    Ok(())
}

impl Database {
    /// Use append-only migration scripts. Empty scripts leave an existing
    /// application's schema and version untouched.
    pub fn open(path: impl AsRef<Path>, config: Config, migrations: &[&str]) -> Result<Self> {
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
        let mut writer = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure(&writer, config)?;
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
            migrate(&mut writer, migrations)?;
        }
        let mut readers = Vec::new();
        for _ in 0..config.readers {
            let reader = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            configure(&reader, config)?;
            reader.pragma_update(None, "query_only", true)?;
            readers.push(Worker::new(reader, config.statement_capacity)?);
        }
        Ok(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            writer: Mutex::new(Worker::new(writer, config.statement_capacity)?),
            config,
            metrics: Mutex::default(),
            handlers: Vec::new(),
            pool: Pool {
                idle: Mutex::new(readers),
                ready: Condvar::new(),
            },
        })
    }

    pub fn on_commit(mut self, handler: impl Fn(&Access) + Send + Sync + 'static) -> Self {
        self.handlers.push(Box::new(handler));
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
        let _active = self.enter()?;
        let start = Instant::now();
        let mut lease = self.pool.take(stop)?;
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
        let (value, access) = {
            let _active = self.enter()?;
            let worker = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let tx = Transaction::new_unchecked(&worker.conn, TransactionBehavior::Immediate)?;
            let mut session = worker.session();
            let before = worker.conn.total_changes();
            let value = f(&mut session)?;
            session.check()?;
            let mut access = session.access();
            if worker.conn.total_changes() == before {
                access.writes.clear();
            }
            tx.commit()?;
            self.metrics.lock().unwrap().commits += 1;
            (value, access)
        };
        if !access.writes.is_empty() {
            for handler in &self.handlers {
                handler(&access);
            }
        }
        Ok(value)
    }

    pub fn checkpoint(&self) -> Result<Checkpoint> {
        let _active = self.enter()?;
        let worker = self.writer.lock().unwrap_or_else(|e| e.into_inner());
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
}
