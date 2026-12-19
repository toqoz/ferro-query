# HTTP attempts and local previews

## Instrument the transport boundary

Wrap each attempt, including retries. The result is returned unchanged.
Use a fixed operation label. Do not pass a concrete URL or user identifier.

```rust
use whit_tracing::http::{Failure, Method, Request, Response};

let response = Request::new(Method::Get, "notes.list").attempt(2).send_async(
    || client.get(url).send(),
    |result| match result {
        Ok(response) => Response::status(response.status().as_u16()),
        Err(e) if e.is_timeout() => Response::Failed(Failure::Timeout),
        Err(_) => Response::Failed(Failure::Transport),
    },
).await;
```

The example uses a reqwest-style client. Use `send` for synchronous calls.
A classification closure runs only when the span is enabled. Keep it free of
application side effects. The wrapper measures the supplied call. A client
that returns at response headers excludes later body reads from the time.

HTTP status codes from 400 upward mark failed client spans. Use
`Response::Received { status, bytes: Some(n) }` when the transferred body
size is already known. Leave it absent for unknown lengths. Dropping a
pending request records cancellation. An unpolled future does no work.
The wrapper never fetches a body or injects headers automatically.

## Look at selected values on a development machine

```sh
cargo run -p whit-tracing --features inspect --example inspect -- --detailed --preview
```

The temporary [sample](examples/inspect.rs) sends timing and preview IDs
to stderr and the synthetic titles to stdout. The first preview contains
Rust and Ruby. The second is empty. Shells and CI can retain stdout, so
use a local, non-persistent viewer for real data.

Enable the `inspect` Cargo feature on `whit-tracing` only in development
builds. Create a short-lived inspector and pass an explicit projection
of an already decoded value. This works inside a query or HTTP classifier.

```rust
use std::time::Duration;
use whit_tracing::inspect::Inspector;

let inspector = Inspector::new(
    &["notes.list"], Duration::from_secs(60), 512,
    |preview| viewer.show(preview.id, preview.text, preview.truncated),
);
inspector.show("notes.list", |out| {
    write!(out, "count={} more={}", page.len(), has_more)
});
```

The operation must exactly match the allowlist. Sessions last at most ten
minutes. A preview is bounded to 16 KiB and truncated on a UTF-8 boundary.
Write directly to the supplied formatter. An intermediate string created
by the application can still allocate without a bound. The viewer runs
synchronously and receives a borrowed string. Whit stores no payload history.

The application chooses safe fields. There is no automatic redaction.
Never project tokens, cookies, secrets or unreviewed bodies. The ordinary
subscriber receives only a numeric preview ID. The OTLP filter excludes
the preview target. Any copies made by the viewer are its responsibility.
