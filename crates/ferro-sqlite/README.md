# Ferro SQLite

File-backed SQLite transactions and dependency tracking for synchronous Rust code. The crate re-exports rusqlite 0.43 with bundled SQLite and hooks. It has no dependency on Ferro Query. Use one compatible version of libsqlite3-sys throughout the application.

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

## Boundaries

- Open the file off the UI thread. The default configuration uses WAL, four read-only connections, one serialized writer, a two-second busy timeout and a 1,000-page automatic checkpoint. `checkpoint()` requests a passive checkpoint. Use a local filesystem that supports WAL.
- Each read uses one deferred transaction. The first read establishes its snapshot. Writes use BEGIN IMMEDIATE. Keep closures short and perform network I/O elsewhere. Use the current session inside a transaction. Re-entering the same database on the same thread returns an error.
- The migration slice is append-only. The first script is version 1. Pending scripts run together before readers open. The owner controls transaction boundaries and user_version. An empty slice leaves externally managed schema versions alone. Reopen after a schema change.
- Each session call accepts one parameterized SQL statement. Use `one` for exactly one row, `optional` for zero or one, `query` for a vector and `rows` for streaming. Use rusqlite row mappers. A suppressed statement error prevents commit. Use `savepoint` to handle a failed operation and continue the outer transaction.
- `read_cancellable` checks cancellation while waiting for a connection and during SQLite VM execution. Cancellation is cooperative. It cannot interrupt arbitrary Rust code or guarantee a deadline during an OS read. Normal reads install no progress callback. Metrics report read attempts, successful commits and the last read and pool wait durations.

## Tracking contract

The SQLite authorizer records potential reads and writes during preparation. The connection retains those table sets alongside its prepared statements. Automatic recompilation during execution can add dependencies. A cache flush drops both statements and metadata. The cache is bounded and flushes on a capacity miss. Table names use ASCII case folding.

The write callback receives a single conservative batch after a successful commit with changes, outside the writer lock. A rollback emits nothing. A rolled-back savepoint contributes only read dependencies. A SQL program may touch fewer tables than its compiled plan. Trigger targets, foreign keys, views and virtual table shadow tables can therefore widen invalidation. The library makes no row-ID completeness claim. Commit handlers must be short and must not panic.

Only managed connections participate. Schema operations belong in migrations. Direct transaction control, ATTACH, DETACH and arbitrary PRAGMAs are rejected in managed statements. Use trusted SQL and bind values. Tracking is a cache-coherence mechanism, not a security sandbox. External processes, file changes, clocks and non-database dependencies need explicit refreshes. For the reactive integration see [ferro-query-sqlite](../ferro-query-sqlite).

## Verification

```sh
cargo test --locked -p ferro-sqlite
cargo bench --locked -p ferro-sqlite --bench reads
```

The benchmark alternates direct rusqlite and managed reads on the same WAL file, with identical transactions, cached SQL and row conversion. It checks 250 rows per read over a 10,000-row fixture, then reports p50/p95/p99 after 100 warmups and 1,000 measured reads per path. These timings exclude UI, FFI and reactive scheduling.
