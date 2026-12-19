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
stderr with their nesting and busy/idle time. Installation fails if another
subscriber is already installed. For a different local destination, pass a
`MakeWriter` to `whit_tracing::subscriber`. Writers run synchronously on the
calling thread. Keep them fast and avoid reentering the application.

If you already use Rust tracing, skip the helper crate and enable these
INFO targets on your own subscriber, including any OpenTelemetry layer.

| Target | Span | Scope |
| --- | --- | --- |
| whit_query | query.run | One generated query or page reader after job acquisition, or a command execution. Includes the generated type name and a failed flag on return. |
| whit_sqlite | sqlite.read | One database read including pool wait and transaction. |
| whit_sqlite | sqlite.write | One write including writer wait, transaction and commit callback. |

The instrumentation records no keys, arguments, SQL, paths, results or error
text. Keep these targets reserved for Whit. The local formatter prints fields
from matching targets and does not sanitize application events.

Nesting follows the current synchronous Rust span. A scheduled refresh starts
a separate operation. Native task context, arbitrary UniFFI exports, OS log
routing and OTLP export are outside this helper. Without the component
features, no tracing dependency is required by Query or SQLite.

Run `cargo test -p whit-tracing` to exercise generated bindings with SQLite.
