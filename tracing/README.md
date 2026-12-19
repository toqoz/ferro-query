# Whit Tracing

Follow an action from Swift or Kotlin into Rust. See when a read was
scheduled, how long the database took and whether the result was applied.

[Native setup](native.md) · [HTTP and local previews](inspection.md) ·
[OpenTelemetry](../examples/otlp) · [Design](design.md)

Enable instrumentation on the Rust components you use.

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
third-party client logs. The HTTP wrapper below uses its own Whit target.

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
query.run{operation="SearchStore" demand="input"}:sqlite.read{db.system.name="sqlite"}:sqlite.query{returned_rows=2 outcome="ok"}
query.run{operation="SearchStore" demand="input"}:sqlite.read{db.system.name="sqlite"}:sqlite.query{returned_rows=0 outcome="ok"}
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
| whit_query INFO | query.run | Generated reader through store completion, or command execution. Includes the generated type name. Successful pages report `items` in the returned window. |
| whit_sqlite INFO | sqlite.read | Pool wait (wait_us), read transaction and cancellation check. |
| whit_sqlite INFO | sqlite.write | Writer wait (wait_us), transaction and commit callbacks. |
| whit_sqlite DEBUG | sqlite.query, sqlite.one, sqlite.optional | Session call including mapping. Successful calls report `returned_rows`. |
| whit_sqlite DEBUG | sqlite.execute | Successful calls report `affected_rows`. A later rollback can still undo the write. |
| whit_sqlite DEBUG | sqlite.rows, sqlite.rows_pair | Cursor callback, including any rows it chooses to consume. Counts are omitted. |

| Additional target | Signal |
| --- | --- |
| whit_query DEBUG | `query.observe` reports ordinary store attachment as hit, miss, stale or in_flight. `query.take_changed` counts coalesced observer IDs. `command.gate` measures admission. |
| whit_sync INFO | [Sync](../sync#trace-a-sync-run) runs, delivery outcomes, pull commits and recovery events. DEBUG adds queue and checkpoint calls. |
| whit_native INFO | `native.task` and named native events in a task. The `operation` also becomes `otel.name`, so OpenTelemetry shows it as the span name. |
| whit_http INFO | `http.client` for each wrapped transport attempt. |

Look for `outcome` on the closing line of each span.

- `ok` means the call returned successfully. A query can still be discarded.
- `busy` means the command gate rejected the call before invoking its writer.
- `cancelled` means SQLite returned `Error::Cancelled`, or a reader returned
  an error with its cancellation flag set. Successful late reads remain `ok`.
- `failed` means another error was returned. Check the innermost failure first.
- `panicked` means execution unwound through the span. Aborting a process
  does not run drop guards. A panic in a commit callback can follow a commit.

## Why did the screen stay the same?

1. Check `query.observe`. A cache hit may need no reader at all.
2. Look at `demand` on `query.run`. A missing visible value starts an
   `input` read. A visible key with cached data starts a `refresh`.
   Speculative work starts a `prefetch`.
3. Check `publication`. An `updated` value replaced the cached revision.
   An `unchanged` value was equal. A `sample` is a changed value accepted
   while a newer refresh is pending. A `discarded` result lost the race.
   An `error` records a failure in the store. A panic has no publication field.
4. `query.take_changed` reports the batch taken by the driver. The count
   includes loading and error changes. It cannot confirm a UI redraw.

The built-in spans exclude keys, SQL text, bindings, row contents and error
messages. Use fixed labels. Reserve Whit target prefixes for Whit because
the formatter prints matching application events without sanitizing them.
Panic hooks are independent of tracing.
