# Whit Query SQLite adapter

The adapter binds [Whit SQLite](../../../sqlite) to one account-scoped ChangeBus. The SQL connections and transaction objects stay on the Rust side. The bus uses the database reader count as its concurrency limit.

Run the [complete example](examples/library.rs) from the workspace root.

```sh
cargo run --locked -p whit-query-sqlite --example library
```

## Learn dependencies from SQL

```rust,ignore
#[query(BookTitles)]
fn titles(db: &ReactiveDb, prefix: String) -> Result<Vec<String>, String> {
    db.read(|r| {
        r.query("SELECT title FROM books WHERE instr(title, ?1) = 1 ORDER BY title LIMIT 50",
                [prefix], |row| row.get(0))
    }).map_err(|e| e.to_string())
}

#[command(notify = external)]
fn add_book(db: &ReactiveDb, title: String) -> Result<(), String> {
    db.write(|tx| {
        tx.execute("INSERT INTO books(title) VALUES (?)", [title])?;
        Ok(())
    }).map_err(|e| e.to_string())
}
```

Create an Arc around `ReactiveDb::new(database, Tables::default())`. Construct the store with `BookTitlesStore::new(4, db.clone())` and call `store.connect(db.bus())` before observing. Construct the command with `AddBookCommand::new(db.bus(), db.clone())`. The optional borrowed context on query functions is injected in Rust. Only the owned key and results cross UniFFI.

Generated queries and pagers supply the store identity during each synchronous read. Use `db.read` even inside shared helpers. This works with `with_reader`, with or without a `reads` declaration. A missing connection or a connection to another session returns an error. Use `connect` for the store itself. A standalone `listen` registration only receives notifications.

Outside a generated reader, `db.read` is an ordinary snapshot. Use `db.observe::<Marker, _>` for manual subscriptions. Inside a generated reader the store identity takes precedence over that marker. Existing `db.database().read(...)` calls follow the same rules. The accessor now returns `&ReactiveDb`, so helpers expecting a raw `&Database` should accept `&ReactiveDb` or take a `&Session` inside the read.

The adapter retains the union of tables across keys of each store type. During discovery each active read remembers distinct tables written since it started. Overlapping writes trigger a refresh once the tables are known. Notifications already sent to that store cover earlier reads.

An empty result or a row mapping error still records the tables SQLite identified. A failure before any table was identified, such as a query against a missing table, adds no dependencies. Unrelated commits do not trigger retries, even when they race that failure. Previously learned tables and explicit declarations still apply to the entire store. Call `store.invalidate(key)` to retry an individual query or `store.refresh()` to refresh a whole store. The adapter does not schedule retries for transient failures.

The worker installs `whit_query::changes::ReadScope` only for the duration of the synchronous call. When moving SQL to a different thread, capture `ReadScope::current()` on the worker and call `scope.run(|| ...)` on the destination thread. Join the work before returning. A spawned task does not inherit the scope automatically.

Generated `read` and `read_checked` calls use the job's cancellation flag. Losing the last observer or discarding the store signals SQLite during pool waits and SQL execution. Arbitrary row mapping code must return on its own. An explicit `read_cancellable` uses the supplied token.

An empty table map is for dynamically tracked readers. Writes through the managed database publish after commit, including background sync writes. Use `notify = external` on these commands so the command layer does not publish a second batch. Keep each atomic command in one write closure. The source of truth is the actual transaction outcome.

## Check declarations

For static dependencies, map each table to a collection marker. For FTS5, map the virtual table. See [tracking limitations](../../../sqlite#tracking-contract) for external content.

```rust,ignore
let tables = Tables::default().bind::<Books>("books").bind::<Tags>("tags");
let db = ReactiveDb::new(database, tables);
```

- Use `#[query(Titles, reads = [Books])]` and `db.read_checked::<TitlesStore, _>(...)`.
- Use `#[command(writes = [Books], notify = external)]` and `db.write_checked::<CreateBookCommand, _>(...)`.
- Validation requires the declared resources to cover all observed accesses of the relevant kind. A missing write declaration aborts before commit. Reads made by a writer are separate from the write set. For physical table assertions use `Session::access().verify(...)`.
- Checked calls work in any build. When using a nonempty map, an unmapped write triggers a session-wide refresh. Whole-table invalidation includes item observers. Changes are never narrowed based on partial update-hook reports.
- Hold one `ReactiveDb` per file at app or account lifetime scope and share it with every store and command. A second `Database::open` of the same file in the same process returns `Error::AlreadyOpen`, because a second bus would not see the first one's commits. On sign-out call `db.close()` before reopening or deleting the file. Expose it from your UniFFI object, since Kotlin and Swift release Rust handles only when the last reference goes away.
- If a different process or library writes through a separate connection, call `db.refresh_all()` after it commits. Opening from another process, such as a widget or app extension, is allowed and is not detected. Keep separate databases and buses for separate accounts.

## Windows and tests

`window` takes two indexed SELECTs and a row mapper in one read transaction. The first scans strictly before the anchor in reverse order. The second starts at the anchor or its successor in display order. Include a unique tie breaker. At most the requested number of rows plus two probes are mapped. SQL scan and sorting work still depend on indexes.

See the [integration tests](tests/integration.rs) for a generated pager, declaration failures, a racing commit and a seeded comparison against independent full SELECTs after 1,000 mutations.
