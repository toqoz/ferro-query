# Ferro SQLite

File-backed SQLite transactions and dependency tracking for synchronous Rust code. The crate re-exports rusqlite 0.43 with bundled SQLite, hooks, functions and collations. It has no dependency on Ferro Query. Use one compatible version of libsqlite3-sys throughout the application.

```rust
use ferro_sqlite::{Config, Database, Result};

fn run(file: &std::path::Path) -> Result<()> {
    let db = Database::open(file, Config::default(), &[
        "CREATE TABLE books(id INTEGER PRIMARY KEY, title TEXT UNIQUE)"
    ])?.on_commit(|batch| println!("{:?}", batch.writes));

    db.write(|tx| {
        tx.execute("INSERT INTO books(title) VALUES (?)", ["Dune"])?;
        Ok(())
    })?;
    let names: Vec<String> = db.read(|r| {
        r.query("SELECT title FROM books ORDER BY title", [], |row| row.get(0))
    })?;
    assert_eq!(names, ["Dune"]);
    Ok(())
}
```

## Migrations and connection setup

`Database::open` accepts SQL scripts. Use `Database::open_with` to mix SQL and Rust steps or configure connections individually.

```rust
use ferro_sqlite::{Config, ConnectionRole, Database, Migration, Result, rusqlite::params};

fn open(file: &std::path::Path) -> Result<Database> {
    Database::open_with(
        file,
        Config::default(),
        &[
            Migration::Sql("CREATE TABLE books(id INTEGER PRIMARY KEY, title TEXT NOT NULL)"),
            Migration::Sql("ALTER TABLE books ADD COLUMN sort_key TEXT"),
            Migration::Rust(&|tx| {
                let books = tx.query("SELECT id, title FROM books", [], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?;
                for (id, title) in books {
                    tx.execute("UPDATE books SET sort_key = ? WHERE id = ?",
                               params![title.trim().to_lowercase(), id])?;
                }
                Ok(())
            }),
        ],
        |conn, role| {
            if role == ConnectionRole::Writer {
                conn.pragma_update(None, "synchronous", "FULL")?;
            }
            Ok(())
        },
    )
}
```

Each step adds one version, starting at 1. Append new steps and leave released steps in place. An empty slice leaves externally managed versions alone. Use SQL steps for schema changes and Rust steps for data transformations. For a large backfill, read bounded batches in key order.

All pending versions share one transaction. Foreign key actions are disabled during migration so rebuilding a parent table cannot cascade into its children. Update child rows explicitly when removing or changing parent keys. A step error or a failed `foreign_key_check` rolls back the entire batch, including `user_version`. Normal writes enforce foreign keys.

The trusted setup hook runs once on the writer before migrations and once per reader after migrations commit. Register custom functions and collations on every connection that uses them. Keep autocommit on and leave schema and data changes to migrations. A reader setup failure aborts opening the database but leaves committed migrations in place.

## Boundaries

- Open the file off the UI thread. The default configuration uses WAL, four read-only connections, one serialized writer, a two-second busy timeout and a 1,000-page automatic checkpoint. `checkpoint()` requests a passive checkpoint. Use a local filesystem that supports WAL.
- Each read uses one deferred transaction. The first read establishes its snapshot. Writes use BEGIN IMMEDIATE. Keep closures short and perform network I/O elsewhere. Use the current session inside a transaction. Re-entering the same database on the same thread returns an error.
- Each session call accepts one parameterized SQL statement. Use `one` for exactly one row, `optional` for zero or one, `query` for a vector and `rows` for streaming. Use rusqlite row mappers. A suppressed statement error prevents commit. Use `savepoint` to handle a failed operation and continue the outer transaction.
- `read_cancellable` checks cancellation while waiting for a connection and during SQLite VM execution. Cancellation is cooperative. It cannot interrupt arbitrary Rust code or guarantee a deadline during an OS read. Normal reads install no progress callback. Metrics report read attempts, successful commits and the last read and pool wait durations.

## Tracking contract

The SQLite authorizer records potential reads and writes during preparation. The connection retains those table sets alongside its prepared statements. Automatic recompilation during execution can add dependencies. A cache flush drops both statements and metadata. The cache is bounded and flushes on a capacity miss. Table names use ASCII case folding.

The write callback receives a single conservative batch after a successful commit with changes, outside the writer lock. A rollback emits nothing. A rolled-back savepoint contributes only read dependencies. A SQL program may touch fewer tables than its compiled plan. Trigger targets, foreign keys and views can therefore widen invalidation. The library makes no row-ID completeness claim. Commit handlers must be short and must not panic.

On open, SQLite identifies shadow tables through `PRAGMA main.table_list`. Accesses to FTS5 shadow tables count as accesses to the virtual table. Declare the FTS table itself. Ordinary tables with similar names stay separate.

For external-content FTS5, keep the index in sync with the content table in the same transaction, for example with triggers. SQLite may cache its internal content lookup across statements. If independent changes to the content table affect the result, join it explicitly or declare dependencies on both tables.

Only managed connections participate. Schema operations belong in migrations. Direct transaction control, ATTACH, DETACH and arbitrary PRAGMAs are rejected in managed statements. Use trusted SQL and bind values. Tracking is a cache-coherence mechanism, not a security sandbox. External processes, file changes, clocks and non-database dependencies need explicit refreshes. For the reactive integration see [ferro-query-sqlite](https://github.com/toqoz/ferro-query/tree/main/crates/ferro-query-sqlite).

## Verification

```sh
cargo test --locked -p ferro-sqlite
cargo bench --locked -p ferro-sqlite --bench reads
```

The benchmark alternates direct rusqlite and managed reads on the same WAL file, with identical transactions, cached SQL and row conversion. It checks 250 rows per read over a 10,000-row fixture, then reports p50/p95/p99 after 100 warmups and 1,000 measured reads per path. These timings exclude UI, FFI and reactive scheduling.
