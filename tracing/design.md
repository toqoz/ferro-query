# Observability design notes

The [usage guide](README.md) describes shipped APIs. The proposals below
are design goals. None of them enables payload collection today.

## Start with the question a developer is asking

| Question | Evidence available now | Next instrumentation |
| --- | --- | --- |
| Why did the screen stay empty? | Reader outcome, page size, SQLite row counts | Distinguish unchanged, published and discarded results, then count coalesced notifications. |
| Why did this run again? | Each actual reader invocation | Record demand source, invalidation and prefetch reuse. Keep cache hits separate from executions. |
| Why was a save slow? | Command, transaction and statement durations | Separate queue wait, database wait and commit time. |
| Did a sync retry succeed? | Local command outcome | Show HTTP attempts, final sync outcome and links to the originating write. |

Capture publication decisions where the store actually applies a result.
A stale generation may still supply a useful sample. Marking an observer
dirty does not prove delivery or a UI redraw. Collect small facts while
holding the store lock and emit them after releasing it.

## Cross-language and network work

Propagate context across generated Swift and Kotlin calls, including worker
handoffs and callbacks. Test concurrent requests, cancellation and task
reuse for context leaks. Use links for a refresh caused by multiple writes.
A queued write may outlive the process that initiated it.

Offer HTTP client instrumentation separately. Begin with method, route
template when available, response status, duration and error class. Report
byte counts only when available without draining or buffering a stream.
Distinguish a caller cancellation from a transport failure. Keep retry
attempts visible even when the overall operation succeeds.

An application may connect a Rust subscriber to its own OpenTelemetry
pipeline. Whit's local outcome is a domain field. Mapping it to span status
requires operation context, particularly for busy and cancelled calls.

## Inspecting values locally

Keep diagnostics usable for arbitrary Rust result types without new Debug
or Serialize bounds. Prefer a typed application projection of selected
fields over formatting a whole result. SQL templates need a trusted source
or sanitization before capture. Bindings and raw SQL stay off by default.

A future inspector should require an explicit local destination and a
short-lived allowlist of operations or routes. A host alone can include
both notes and authentication endpoints. Exclude credentials, cookies and
authorization headers. Skip unrecognized content. Apply byte and retention
limits before allocating, preserve UTF-8 boundaries and label truncation.

Keep captured values out of ordinary span attributes and exporter queues.
Correlate local records by trace and span IDs. Test with sentinel secrets
across stderr, OS logs, OTLP, crash reporting and the local sink. Verify
that disabling inspection prevents serialization and extra cursor reads.

## References

- [OpenTelemetry HTTP spans](https://opentelemetry.io/docs/specs/semconv/http/http-spans/)
- [SQL client operations](https://opentelemetry.io/docs/specs/semconv/db/sql/)
- [Recording errors](https://opentelemetry.io/docs/specs/semconv/general/recording-errors/)
