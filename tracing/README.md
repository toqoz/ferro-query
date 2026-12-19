# Whit Tracing

See which generated operation performed a database read or write and how
long each took. Enable instrumentation on the Rust components you use.

```toml
[dependencies]
whit-query = { path = "vendor/whit/query/rust/whit-query", features = ["tracing"] }
whit-sqlite = { path = "vendor/whit/sqlite", features = ["tracing"] }
whit-tracing = { path = "vendor/whit/tracing" }
```

Call this once in the application before starting workers.

```rust
whit_tracing::init()?;
```

This installs a process-wide subscriber that writes completed spans to
stderr. Installation fails if another subscriber is already installed.
Applications with their own subscriber can skip the helper crate and enable
the targets below. The local helper filters out other targets, including
application and HTTP logs.

## Try it locally

Run [the search example](examples/inspect.rs) from the workspace root.
It creates a temporary database, searches twice, and cleans up on exit.

```sh
cargo run -p whit-tracing --example inspect
cargo run -p whit-tracing --example inspect -- --detailed
```

Both searches succeed. The standard view shows a database read inside each
search. The detailed view adds the following lines, shortened here.

```text
query.run{operation="SearchStore"}:sqlite.read:sqlite.query{returned_rows=2 outcome="ok"}
query.run{operation="SearchStore"}:sqlite.read:sqlite.query{returned_rows=0 outcome="ok"}
```

An empty result is a successful read. If the statement returned rows and the
screen is empty, check the mapping and whether the observer still wants that
result. A reader can finish successfully after its key has changed.

For the detailed view in an application that depends on Rust `tracing`,
use this in place of `init()` during development.

```rust
tracing::subscriber::set_global_default(
    whit_tracing::detailed_subscriber(std::io::stderr),
)?;
```

Both `subscriber(writer)` and `detailed_subscriber(writer)` accept a
`MakeWriter`. Writes are synchronous and may occur inside a transaction.
Keep the writer fast and avoid calling back into Whit. A slow writer adds
time to parent spans. Parent times already include child work.

## Reading a trace

| Target and level | Span | Scope |
| --- | --- | --- |
| whit_query INFO | query.run | Generated reader after job acquisition, or command execution. Includes the generated type name. Successful pages report `items` in the returned window. |
| whit_sqlite INFO | sqlite.read | Pool wait, read transaction and cancellation check. |
| whit_sqlite INFO | sqlite.write | Writer wait, transaction and commit callbacks. |
| whit_sqlite DEBUG | sqlite.query, sqlite.one, sqlite.optional | Session call including mapping. Successful calls report `returned_rows`. |
| whit_sqlite DEBUG | sqlite.execute | Successful calls report `affected_rows`. A later rollback can still undo the write. |
| whit_sqlite DEBUG | sqlite.rows, sqlite.rows_pair | Cursor callback, including any rows it chooses to consume. Counts are omitted. |

Look for `outcome` on the closing line of each span.

- `ok` means the call returned successfully. A query can still be discarded.
- `busy` means the command gate rejected the call before invoking its writer.
- `cancelled` means SQLite returned `Error::Cancelled`, or a reader returned
  an error with its cancellation flag set. Successful late reads remain `ok`.
- `failed` means another error was returned. Check the innermost failure first.
- `panicked` means execution unwound through the span. Aborting a process
  does not run drop guards. A panic in a commit callback can follow a commit.

Whit records no keys, SQL text, bindings, row contents or error messages.
Reserve these targets for Whit. The formatter prints matching application
events without sanitizing them. Panic hooks are independent of tracing.

Nesting follows synchronous Rust execution. Scheduled refreshes start
separate operations. See [the design notes](design.md) for proposed work
on native context, network diagnostics and local inspection.
