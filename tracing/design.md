# Observability design

[Usage](README.md) · [Native integration](native.md) ·
[HTTP and previews](inspection.md) · [OTLP example](../examples/otlp)

## Boundaries

| Question | What Whit measures | What the application knows |
| --- | --- | --- |
| Why did the screen stay empty? | Reader outcome, publication decision, page size, row counts, coalesced observer IDs | Mapping, rendering and whether the screen is still visible |
| Why did this run again? | Input, refresh, prefetch and ordinary cache attachment | Which user action or remote change caused invalidation |
| Why was a save slow? | Command admission, database wait, transaction and statement timings | Business logic and external services |
| Did a retry succeed? | Each wrapped HTTP attempt, status and error category | Final sync outcome and durable retry policy |

The store decides whether to keep a result while holding its lock. It
returns a small report so the generated reader can record it after unlocking.
An invalidated read may still supply a useful sample. Marking an observer
dirty does not prove delivery or a redraw.

## Causality

A native scope owns a Rust span handle. Each generated traced command enters
the parent only for its synchronous call on a worker. A Rust async HTTP
future enters on each poll. No thread-local guard survives an await.
An error accompanied by the reader cancellation signal follows the store's
cancellation policy. Successful late reads can still refresh the cache.

A scheduled refresh may combine several writes. A durable retry may cross
process boundaries. Neither has a unique live parent. Applications can add
links in their telemetry layer when they retain the initiating contexts.
Whit does not persist trace IDs in user data.

## Data minimization

The components require no Debug or Serialize bounds for tracing. They count
materialized rows and pages directly. They never advance streams for
diagnostics. SQLite uses operation labels rather than inspecting arbitrary
SQL for literals. HTTP clients supply fixed labels and transport metadata.

Value inspection is a separate, feature-gated path with its own allowlist,
expiry and byte limit. The application selects and redacts a projection.
Only an ID reaches the local subscriber. The viewer is synchronous and owns
any retention policy. The SDK example excludes the preview target.

## References

- [OpenTelemetry HTTP spans](https://opentelemetry.io/docs/specs/semconv/http/http-spans/)
- [SQL client operations](https://opentelemetry.io/docs/specs/semconv/db/sql/)
- [Recording errors](https://opentelemetry.io/docs/specs/semconv/general/recording-errors/)
