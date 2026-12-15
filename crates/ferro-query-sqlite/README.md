# Ferro Query SQLite adapter

The adapter binds [Ferro SQLite](../ferro-sqlite) to one account-scoped ChangeBus. The SQL connections and transaction objects stay on the Rust side. The bus uses the database reader count as its concurrency limit.

Run the [complete example](examples/library.rs) from the workspace root.

```sh
cargo run --locked -p ferro-query-sqlite --example library
```

## Learn dependencies from SQL

```rust,ignore
#[query(BookTitles)]
fn titles(db: &ReactiveDb, prefix: String) -> Result<Vec<String>, String> {
    db.observe::<BookTitlesStore, _>(|r| {
        r.query("SELECT title FROM books WHERE instr(title, ?1) = 1 ORDER BY title LIMIT 50",
                [prefix], |row| row.get(0))
    }).map_err(|e| e.to_string())
}

#[command(notify = external)]
fn add_book(db: &ReactiveDb, title: String) -> Result<(), String> {
    db.database().write(|tx| {
        tx.execute("INSERT INTO books(title) VALUES (?)", [title])?;
        Ok(())
    }).map_err(|e| e.to_string())
}
```

Create an Arc around `ReactiveDb::new(database, Tables::default())`. Construct the store with `BookTitlesStore::new(4, db.clone())` and call `store.connect(db.bus())` before observing. Construct the command with `AddBookCommand::new(db.bus(), db.clone())`. The optional borrowed context on query functions is injected in Rust. Only the owned key and results cross UniFFI.

Without a reads declaration, a store listens for its own type. Use that same generated type in `observe`. The adapter accumulates a union of tables for all keys of that type over the session lifetime. A commit racing dependency discovery conservatively invalidates the active reader. A failed discovery leaves that marker eligible on every subsequent commit. The memory cost depends on distinct tables and reader types, not on the number of search strings.

An empty table map is for dynamically tracked readers. Writes through the managed database publish after commit, including background sync writes. Use `notify = external` on these commands so the command layer does not publish a second batch. Keep each atomic command in one write closure. The source of truth is the actual transaction outcome.

## Check declarations

For static dependencies, explicitly map every physical table to a collection marker.

```rust,ignore
let tables = Tables::default().bind::<Books>("books").bind::<Tags>("tags");
let db = ReactiveDb::new(database, tables);
```

- Use `#[query(Titles, reads = [Books])]` and `db.read_checked::<TitlesStore, _>(...)`.
- Use `#[command(writes = [Books], notify = external)]` and `db.write_checked::<CreateBookCommand, _>(...)`.
- Validation requires the declared resources to cover all observed accesses of the relevant kind. A missing write declaration aborts before commit. Reads made by a writer are separate from the write set. For physical table assertions use `Session::access().verify(...)`.
- Checked calls work in any build. When using a nonempty map, an unmapped write triggers a session-wide refresh. Whole-table invalidation includes item observers. Changes are never narrowed based on partial update-hook reports.
- If a different process or library writes through a separate connection, call `db.refresh_all()` after it commits. Keep separate databases and buses for separate accounts.

## Windows and tests

`window` takes two indexed SELECTs and a row mapper in one read transaction. The first scans strictly before the anchor in reverse order. The second starts at the anchor or its successor in display order. Include a unique tie breaker. At most the requested number of rows plus two probes are mapped. SQL scan and sorting work still depend on indexes.

See the [integration tests](tests/integration.rs) for a generated pager, declaration failures, a racing commit and a seeded comparison against independent full SELECTs after 1,000 mutations.
