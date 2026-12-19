# Native tracing

Add the [Rust dependencies](README.md), then export the bridge once in the
component that owns the generated models. Annotate commands that should
accept a native parent, or pass the parent to your own exports as shown
[below](#pass-the-parent-to-your-own-exports). Existing direct command calls
keep their signature.

```rust
uniffi::setup_scaffolding!();
whit_tracing::export!();

#[whit_query_uniffi::command(trace = crate::WhitTrace, writes = [Products])]
fn rename_product(input: Rename) -> Result<(), WriteFailure> {
    // Application write
    save(input)
}
```

Regenerate the bindings and models together with Whit Build. It emits
the task helpers in `WhitModels.swift` and `WhitModels.kt` whenever the
component exports `WhitTrace`, with or without queries, commands or the
`query` setting. A component without queries gets no `WhitCompose.kt` and
no WhitQuery import. The Kotlin helpers use the package from `uniffi.toml`
and need kotlinx-coroutines. A build without `query` skips the helpers,
with a warning, when `uniffi.toml` renames or excludes `WhitTrace` or a
member they call. See the
[Catalog component](../examples/catalog/src/lib.rs) and
[command](../examples/catalog/src/writes.rs).

## Choose one subscriber at startup

For local system logs install the bridge once, before creating worker
tasks. A false return means installation failed or the process already
has a subscriber. Skip installation when using a custom Rust subscriber
such as the [OTLP example](../examples/otlp).

Swift on Apple platforms uses a private OSLog message.

```swift
let installed = installWhitTracing(
    detailed: true,
    targets: [],
    sink: WhitSystemLog(subsystem: "com.example.catalog")
)
```

Kotlin on Android supplies the destination. The same interface works on
the JVM without an Android dependency.

```kotlin
val installed = installWhitTracing(true, emptyList(), object : WhitLogSink {
    override fun writeLine(line: String) {
        android.util.Log.d("Whit", line)
    }
})
```

To also see spans and events from the application's own Rust code, pass
their targets, such as `["app_core"]`.
A target matches its prefix, at INFO or DEBUG when detailed. Fields are
printed as recorded, so keep user data out of them. Targets beginning with
`whit` are reserved, and the call returns false without installing.

The process-wide sink runs on a background thread. Keep it independent of
screen and account lifetimes. Avoid throwing, blocking or logging back
through the same subscriber. The queue holds 256 lines, caps each line at
4096 bytes and drops new lines under pressure. Do not use it as an audit log.

## Follow a user action

Use fixed names without account IDs, URLs, file names or typed text.

```swift
try await WhitTracing.withSpan("catalog.rename") {
    WhitTracing.event("submit")
    try await rename(Rename(id: 1, name: "Ruby"))
}
```

```kotlin
withWhitSpan("catalog.rename") {
    whitEvent("submit")
    RenameProductAction(rename)(Rename(1u, "Ruby"))
}
```

Swift 6 preserves the caller’s isolation with `#isolation`. Use the same
helper from the main actor, a background task or a custom actor. Swift
captures the task-local parent before dispatching the blocking call.
Kotlin carries it in a coroutine context element across dispatcher switches.
The Rust command enters the parent only during synchronous execution.
Named events outside the helper scope are ignored. Use structured child
tasks. Detached work must establish its own scope. A busy rejection in
the native wrapper before FFI produces no Rust command span.

A scheduled query refresh can combine several writes and runs as a
separate operation.

## Pass the parent to your own exports

Stateful layers such as an editor object often expose plain
`#[uniffi::export]` methods instead of commands. Accept an optional parent
and run the body under it. `None` runs the body unchanged.

```rust
#[uniffi::export]
impl DraftEditor {
    pub fn save(&self, parent: Option<Arc<WhitTrace>>) -> Result<(), DraftError> {
        WhitTrace::scope(parent.as_deref(), || self.save_now())
    }

    pub async fn sync(&self, parent: Option<Arc<WhitTrace>>) -> Result<(), SyncError> {
        WhitTrace::instrument(parent.as_deref(), self.sync_now()).await
    }
}
```

`scope` enters the parent only for the synchronous call. `instrument`
enters it on each poll, so no guard crosses an await. Pass the current
helper scope from the native side.

```swift
try await WhitTracing.withSpan("draft.save") {
    try editor.save(parent: WhitTracing.current)
}
```

```kotlin
withWhitSpan("draft.save") {
    editor.save(currentWhitTrace())
}
```

Read the current scope before dispatching to another queue or thread.

## Restore

Restore has no Rust dependency. Apple checkpoint loads and writes log their
outcome and duration at debug level in subsystem `dev.whit.restore`,
category `checkpoint`. Compose logs the visit-ID saver's save and restore
time and visit count through `java.util.logging` at FINE on `WhitRestore`.
These are local diagnostics. They exclude IDs, field values and paths.
Compose's timing covers the visit list only, excluding OS persistence.
