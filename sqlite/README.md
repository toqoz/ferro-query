# Whit SQLite

File-backed SQLite transactions and dependency tracking for synchronous Rust code. The crate re-exports rusqlite 0.43 with bundled SQLite, hooks, functions and collations. It has no dependency on Whit Query. Use one compatible version of libsqlite3-sys throughout the application.

```rust
use whit_sqlite::{Config, Database, Result};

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
use whit_sqlite::{Config, ConnectionRole, Database, Migration, Result, rusqlite::params};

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

### Recovering from an upgrade failure

Handle the result of opening the database at startup. Keep the original file and report the error. Never erase user data to get past a failed upgrade.

- `Error::MigrationFailed { version, source }` identifies the one-based step that stopped the batch. The original error is available through `std::error::Error::source`. A later step cannot run past this failure. Reproduce the failing upgrade and resolve its cause before retrying.
- `Error::ForeignKeyViolations { from, to, violations }` reports the starting version and the target of the **whole batch**. The final check includes old orphans, even when a pending step changes an unrelated table. Without pending steps, opening the file does not run this check. Each group has a child table, parent table, constraint index, count and one example row ID when available. Use `PRAGMA foreign_key_list(child_table)` to look up the index. A child row can violate several constraints. WITHOUT ROWID tables have no sample row ID.

All pending steps run before the final foreign key check. For a known orphan, append a step that restores the intended relationship according to your application's data model. Reopening the original database runs the rolled-back steps and the new step together. Whit does not infer a repair or ignore existing violations.

### Testing upgrades

Test a fresh install and upgrades from each supported version. Open a temporary file using `Database::open(path, config, &steps[..n])` for SQL or `Database::open_with(path, config, &steps[..n], setup)` for mixed steps. Populate it with representative data, close it and reopen with the full list. Check the resulting data as well as the version.

To simulate an old writer, open the **test fixture** with `whit_sqlite::rusqlite::Connection` and disable foreign keys on that connection before inserting an orphan. Verify rollback and then reopen with a repair step appended. See the [regression tests](https://github.com/toqoz/whit/blob/main/sqlite/tests/migrations.rs). In production, enable `PRAGMA foreign_keys = ON` on every external writer before starting a transaction.

Keep each Rust step self-contained. Copy and freeze the transformation it needs in its own versioned file. Calling a changing application helper can silently change what a fresh install does.

### Pinning the migration checker

Each `whit-sqlite` package includes a standalone `tools/migrations.py` and an `examples/upgrade` project. The optional checker uses the Python 3 standard library. Inline migrations work without it.

After adding `whit-sqlite` and generating `Cargo.lock`, run this once from your application's workspace root. It copies the checker from the exact dependency Cargo resolved, including Git and path dependencies.

```sh
python3 - <<'PY'
import json, subprocess
from pathlib import Path

metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--format-version", "1"])
matches = [p for p in json.loads(metadata)["packages"] if p["name"] == "whit-sqlite"]
if len(matches) != 1:
    raise SystemExit("Expected one whit-sqlite dependency. Check cargo tree before copying.")
source = Path(matches[0]["manifest_path"]).parent / "tools" / "migrations.py"
data = source.read_bytes()
target = Path("tools/migrations.py")
target.parent.mkdir(exist_ok=True)
with target.open("xb") as out:
    out.write(data)
print(f"Copied {source}")
PY
```

Commit the copied script with `Cargo.lock` and use that copy locally and in CI. The command refuses to overwrite an existing file. When upgrading Whit, move the old copy aside, repeat the copy, review the diff and check the index against your last release. Update the checker and index together if the format changes. Fetching a script from a moving branch can change the generated bytes without a dependency update.

### Checking released steps in CI

1. Put each step in a dedicated directory, for example `src/migrations/v001_books.sql` or `src/migrations/v002_fill.rs`. Start at 1 with no gaps. Zero padding is optional. A name starting with `v`, digits and an underscore must end in exactly `.sql` or `.rs` in lowercase. A Rust file defines `pub fn migrate(tx: &mut whit_sqlite::Session<'_>) -> whit_sqlite::Result<()>`.
2. Run `python3 tools/migrations.py src/migrations --append` and commit the files and generated `mod.rs`. Declare `mod migrations;` and pass `migrations::STEPS` to `Database::open_with`.
3. Run `python3 tools/migrations.py src/migrations` in CI. Add `--base v1.0.0` with your last release tag or a trusted commit available locally to catch a rewritten index as well.

Format new Rust steps before recording them. The generated module declarations and step list use `#[rustfmt::skip]` so `cargo fmt` preserves recorded files and numeric order across edition changes. Running `rustfmt` directly on a step can still change it.

For an older index without these attributes, run `--append` once and commit the updated `mod.rs`. The checker verifies the original index and hashes before updating it. The old format remains valid as a `--base` reference. If a formatter already changed a released file, restore its recorded contents first.

The index pins the order, names and SHA-256 hashes of the file contents. Use `.gitattributes` to keep line endings consistent across checkouts, as in the example. The checker rejects edits, deletions and reordering. It cannot detect changes to external functions or dependencies. Hashes live in comments and add no database tables or runtime checks.

## Boundaries

- Keep one `Database` per file for the lifetime of the app or signed-in account, and share it. Commit callbacks only see writes made through their own instance. Opening a file that is already open in the same process, through any path or symlink, returns `Error::AlreadyOpen`. Call `close()` to release it explicitly, for example on sign-out before reopening or deleting the file. `close()` waits for in-progress reads and writes on other threads, then later calls return `Error::Closed`. Dropping the last handle also releases the file, but in Kotlin and other garbage-collected bindings that can happen much later, so expose and call `close()`. Other processes, such as widgets or app extensions sharing an App Group, are not detected and may open the same file. Their writes are not tracked.
- Open the file off the UI thread. The default configuration uses WAL, four read-only connections, one serialized writer, a two-second busy timeout and a 1,000-page automatic checkpoint. `checkpoint()` requests a passive checkpoint. Use a local filesystem that supports WAL.
- Each read uses one deferred transaction. The first read establishes its snapshot. Writes use BEGIN IMMEDIATE. Keep closures short and perform network I/O elsewhere. Use the current session inside a transaction. Re-entering the same database on the same thread returns an error.
- Each session call accepts one parameterized SQL statement. Use `one` for exactly one row, `optional` for zero or one, `query` for a vector and `rows` for streaming. Use rusqlite row mappers. A suppressed statement error prevents commit. Use `savepoint` to handle a failed operation and continue the outer transaction.
- `read_cancellable` checks cancellation while waiting for a connection and during SQLite VM execution. Cancellation is cooperative. It cannot interrupt arbitrary Rust code or guarantee a deadline during an OS read. Normal reads install no progress callback. Metrics report read attempts, successful commits and the last read and pool wait durations.

## Tracking contract

The SQLite authorizer records potential reads and writes during preparation. The connection retains those table sets alongside its prepared statements. Automatic recompilation during execution can add dependencies. A cache flush drops both statements and metadata. The cache is bounded and flushes on a capacity miss. Table names use ASCII case folding.

The write callback receives a single conservative batch after a successful commit with changes, outside the writer lock. A rollback emits nothing. A rolled-back savepoint contributes only read dependencies. A SQL program may touch fewer tables than its compiled plan. Trigger targets, foreign keys and views can therefore widen invalidation. The library makes no row-ID completeness claim. Commit handlers must be short and must not panic.

`Session::signal::<T>()` asks for the `Database::on_signal::<T>` handlers to run after this write commits. Use a marker type per kind of follow-up work, such as a sync queue receiving new work, so a library can wake its worker without inspecting tables that it also updates for bookkeeping. Signals coalesce per type, so a transaction calls each handler at most once. They run after the commit handlers and outside the writer lock, independently of whether rows changed. A rollback, a commit failure or a rolled-back savepoint discards its signals. Reads and migrations ignore them.

On open, SQLite identifies shadow tables through `PRAGMA main.table_list`. Accesses to FTS5 shadow tables count as accesses to the virtual table. Declare the FTS table itself. Ordinary tables with similar names stay separate.

For external-content FTS5, keep the index in sync with the content table in the same transaction, for example with triggers. SQLite may cache its internal content lookup across statements. If independent changes to the content table affect the result, join it explicitly or declare dependencies on both tables.

Only managed connections participate. Schema operations belong in migrations. Direct transaction control, ATTACH, DETACH and arbitrary PRAGMAs are rejected in managed statements. Use trusted SQL and bind values. Tracking is a cache-coherence mechanism, not a security sandbox. External processes, file changes, clocks and non-database dependencies need explicit refreshes. For the reactive integration see [whit-query-sqlite](https://github.com/toqoz/whit/tree/main/query/rust/whit-query-sqlite).

## Verification

```sh
cargo test --locked -p whit-sqlite
cargo bench --locked -p whit-sqlite --bench reads
```

The benchmark alternates direct rusqlite and managed reads on the same WAL file, with identical transactions, cached SQL and row conversion. It checks 250 rows per read over a 10,000-row fixture, then reports p50/p95/p99 after 100 warmups and 1,000 measured reads per path. These timings exclude UI, FFI and reactive scheduling.
