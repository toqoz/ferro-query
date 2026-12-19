# Export Whit spans over OTLP/HTTP

Run the self-contained loopback test first. It starts a local HTTP listener,
decodes the protobuf export and checks the parent ID, trace ID and client kind.

```sh
cargo test --locked --manifest-path examples/otlp/Cargo.toml
```

To view the same trace, start a local OTLP/HTTP collector on port 4318.

```sh
cargo run --locked --manifest-path examples/otlp/Cargo.toml
```

[The example](src/main.rs) creates a native task named `demo.refresh`
and a child HTTP client attempt named `catalog.list` using a synthetic
200 response. Only the export goes over the network. Look for service
`whit-demo` and span names `demo.refresh` and `http.client`. The native
task records its operation as `otel.name`, which replaces the fixed
`native.task` name in OpenTelemetry.

This workspace keeps the SDK and transport outside the mobile dependency
graph. To integrate it, install the layer instead of calling
`whit_tracing::init()`. Choose your own sampling, resource, authentication,
TLS and shutdown settings. The demo deliberately forces sampling and uses
plain HTTP on loopback. Keep the provider alive for the application lifetime.
The filter `whit_tracing::targets(false)` includes ordinary Whit spans.
Use `true` to include DEBUG diagnostics. Neither setting exports local previews.
Use the HTTP client's propagation middleware if a remote service needs
W3C trace headers.
