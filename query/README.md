# Whit Query host drivers

Use one generated Queries instance per Rust store. Each instance owns a driver. Each driver drains observer tokens, reads complete values on background workers, and sleeps until the next deadline or an explicit wake. The generated methods wake the driver automatically. Stores connected to a session change bus wake automatically after a matching command commits. For changes outside the bus, invalidate the affected keys through the generated Queries instance. If Rust already queued the work, call wake directly.

Generated query drivers default to two concurrent readers per store. Set `parallelism` to 1 for a serial source. The Rust scheduler selects a ready key when a worker runs and admits only one read per key. Each call occupies one worker until completion. Connect stores to the same Rust ChangeBus to share a session-wide concurrency limit. Independent buses receive separate budgets.

The generated paging adapters conflate viewport events and call Rust off the UI thread. A range belongs to the displayed revision. Keep a stable item ID across refreshes. SwiftUI tracks the clipped leading row and adjusts its offset when idle. Compose uses the previous layout and requests its saved index and pixel offset before publishing the replacement. Neither adapter forces offset correction during a fling. Device layout checks are still required.

A generated list accepts `placeholder`, `debounceMs` and `keepPrevious`. Set shared defaults on the Rust query. The Kotlin `observeFilters` API follows a StateFlow without reopening the handle. The Swift model follows changes to its key. Use `isPreviousData` for a former query result and `isPlaceholderData` for a local preview. Neither is authoritative for editing.

## Swift

Use the Swift package or add all files in [swift](swift) to your target. The [example model](../examples/catalog/swift/Reactive.swift) creates a fresh observer for each task lifetime and applies complete values on the main actor. On SwiftUI platforms with Observation support, keep the model in view state and call it from a task.

```swift
TextField("Search", text: $model.key)
    .task { await model.run() }
```

Use a bindable model for the text field. Keep the subscription handle alive while consuming its stream. Terminating the stream detaches the observer. The stream buffers only the newest complete state.

## Kotlin

Add the sources in [Kotlin sources](kotlin/src/main/kotlin/whit/query) and kotlinx-coroutines-core to your target. The [example](../examples/catalog/kotlin/Reactive.kt) accepts a StateFlow of input text and returns a cold Flow. Share it in a view model if multiple views need the same observer.

```kotlin
val searches = SearchQueries(viewModelScope, store)
val results = searches.observe(input, debounceMs = 30u, keepPrevious = true)
    .stateIn(viewModelScope, SharingStarted.WhileSubscribed(), null)
```

The generated rememberQuery extension uses repeatOnLifecycle(STARTED) by default. For manual Flow collection, use collectAsStateWithLifecycle. Cancel collectors before closing the underlying store. Stop the driver when its owner is destroyed. Cancellation detaches the observer even when its last search is still running.

Run the [host checks](../examples/catalog) to exercise both drivers without a mobile SDK.

The caller owns the store. Scope the Queries instance to the view model or session, outside composition. A collector owns its observer handle, and its finally block unsubscribes and closes that handle. Stop collectors, call the generated stop method to join the worker, then close the store. Other views sharing a store continue to run if a single view stops.

## Generated Compose lists

Pass the same stable key to the query and the list. Keep this key function stable for the lifetime of the query. Reconciliation runs on the driver's background dispatcher. A new row reuses an old object only when both its key and Kotlin equality match. Use immutable rows with equality covering everything rendered. Ordinary list queries can omit itemKey to skip reconciliation. Paging requires it. Supply a dedicated LazyListState and do not interleave headers with data rows.

```kotlin
val list = rememberLazyListState()
val page = feeds.rememberQuery(10_000u, list, itemKey = { it.toLong() })
LazyColumn(state = list) {
    items(page.data.orEmpty(), key = { it.toLong() }) { Text(it.toString()) }
}
```

The generated code targets AndroidX Lifecycle 2.9.2 (runtime and runtime-compose), kotlinx.coroutines 1.10.2 and the Compose compiler. The [headless test](../examples/catalog/compose/LifecycleCheck.kt) verifies read tracking, stop, restart and disposal.

## Declarative views

The Swift package at the repository root exposes WhitQuery. Import it in your app with WhitModels.swift. The generator supplies QuerySession and a typed observed factory. The sample check script compiles the adapter sources directly. In a package-based application, import WhitQuery alongside the generated binding module.

- [QueryView](swift/SwiftUI.swift) binds a QueryModel to the view task on iOS 17 or macOS 14 and newer. Create the model once in @State. Change its key to reuse the current subscription.
- [InfiniteQueryList](swift/SwiftUI.swift) uses scroll visibility changes on iOS 18 or macOS 15 and newer. Pass a unique stable ID key path. Earlier systems can use QueryView and report the visible range manually.
- [collectAsQueryState](kotlin/src/main/compose/whit/query/WhitQuery.kt) collects a stable Flow in composition. For lifecycle-aware collection, use presented() directly with collectAsStateWithLifecycle.
- [collectAsLazyItems](kotlin/src/main/compose/whit/query/WhitQuery.kt) takes the same LazyListState and key function used by LazyColumn. The list must contain only data rows. Its source identity must change when the backing store or filter changes.

Both adapters expose the latest value immediately. The loading indicator defaults to a 150 ms delay. A second loading emission within the same read does not restart the timer. Finish or cancel the subscription to clear it. The search example excludes the debounce interval from loading time.

See the working [SwiftUI view](../examples/catalog/swift/CatalogView.swift) and [Compose functions](../examples/catalog/compose/CatalogList.kt). The host tests do not measure pixel offsets. Stable identity lets the platform keep a visible row across replacement, subject to the native layout engine.

## Persisting list positions

For a bidirectional (seekable) query, opt in to positions with a nonzero
schema version in the Rust attribute:

```rust
#[whit_query_uniffi::infinite_query(Directory, cursor = row_key, position = 1)]
```

Enable the `position` feature of `whit-query` in the application crate
(`whit-query = { version = "…", features = ["position"] }`); the generated
code uses its bundled `serde_json`, so the application does not need its
own dependency. The filter must have a
lossless Serde representation and the ordered cursor must implement
Serde Serialize and Deserialize (derive these for custom record/enum
types). Include all filter and sort conditions in the filter type.
Rust serializes the leading row cursor and a structural filter identity
with the query name and version. Increase the version when cursor or
ordering semantics change. By default the query name is the Rust path
(`module_path!()` and the query type), so moving the query to another
module discards saved positions and the list opens at its initial anchor.
Give a stable name to keep positions across such refactors:

```rust
#[whit_query_uniffi::infinite_query(Directory, cursor = row_key, position = 1,
    position_name = "catalog.directory")]
```
 Incompatible, malformed or mismatched
positions are ignored; the ordinary initial anchor is used instead.
There is no requirement for Serde on queries that do not opt in, and
continuation-only forward pagination does not support this feature.

The generator provides a per-query position name and a Compose Saver.
The shared native value holds the Rust-validated token, a platform-local
offset and a display-layout identifier. Use a separate field per list in
a visit. These APIs work with arbitrary application-owned state; neither
Query nor Restore depends on the other.

SwiftUI (apply the normal visit scope and create the model with the
restored filter before its first task runs):

```swift
@RestorableState("search") private var search = ""
@RestorableState("directory-position") private var position: DirectoryPosition? = nil

// Pass the restored search to the generated observed factory.
// Keep that model in @State and update its key as the search changes.
InfiniteQueryList(model, id: \.id, restoring: $position) { row in
    Text(row.name)
}
```

Compose (inside the visit's saveable state provider, when using Restore):

```kotlin
var search by rememberSaveable { mutableStateOf("") }
val position = rememberSaveable(stateSaver = DirectoryPositionSaver) {
    mutableStateOf<DirectoryPosition?>(null)
}
// The old window's list index is not a meaningful restore position.
val list = remember { LazyListState() }
val page = directory.rememberQuery(search, list, itemKey = { it.id.toLong() },
    restoring = position)
LazyColumn(state = list) {
    items(page.data.orEmpty(), key = { it.id.toLong() }) { Text(it.name) }
}
```

The adapters apply the initial cursor once per observer (including a new
observer after a lifecycle restart). They capture a settled user scroll
and attempt to capture a current position when a scene deactivates or an
activity pauses. Loading, placeholder and previous-query windows cannot
produce a checkpoint. Automatic anchor corrections do not themselves
save a new position. An interrupted scroll or unavailable current window
can leave the last saved position intact. Compose tracks drag/fling
interactions, not arbitrary programmatic scrolling. If the saved anchor
is deleted or the layout changed (text size and density; on SwiftUI
also the list width, e.g. rotation or Split View), start at the resolved
row without applying its old offset. Native layout can further clamp
the requested offset.

**Persistence is opt-in, not encrypted.** The cursor token contains the
serialized filter and cursor. It is an identity check, not a secret hash;
do not persist these values or the search field if they contain sensitive
information. Use account-specific visits/owners and separate sources as
usual. Never use a cursor token as authorization.

The [mobile catalog](../examples/catalog/mobile) combines position and
search restoration on both platforms.

## Build the JVM artifact

Use Gradle 8.14.3 and JDK 17 or 21. Run `gradle -p query/kotlin build` from the repository root to create the binary and sources jars under query/kotlin/build/libs. For a local consumer, `gradle -p query/kotlin publishToMavenLocal` installs dev.whit.query:whit-query:0.1.0-SNAPSHOT. The host supplies Compose runtime and foundation. The build compiles against JetBrains Compose Desktop 1.8.2 and does not bundle a UI toolkit. For Android builds that need to compile against a particular Compose BOM, include the `kotlin/src/main/kotlin` and `kotlin/src/main/compose` source directories in the Android module instead.

## UniFFI settings

Whit reads `uniffi.toml` for each crate in the library, as UniFFI 0.33 does,
and spells every name the way UniFFI's Swift and Kotlin generators do. Only
the `[bindings.swift]` and `[bindings.kotlin]` sections are read, and only
for the languages being generated. Without a `uniffi.toml`, or with settings
that do not touch what the generated files use, Whit prints nothing.

| Setting | Effect on the generated files |
| --- | --- |
| Kotlin `package_name` | Used for the generated files. |
| Kotlin `external_packages` | Types from other crates are imported from their package. |
| Swift `omit_argument_labels` | Calls and conformances omit labels to match. |
| `rename` of your own types | Followed. Keys, values, inputs and errors use the new name. |
| `custom_types` | Followed. Its `imports` are added to the generated files. |
| `rename`, `exclude` of anything else | Allowed unless they change a member the generated files use (see below). |
| Other UniFFI 0.33 keys, such as Swift `module_name` or Kotlin `cdylib_name` | None. Compile the Swift files into the module of the Swift bindings. |

Whit checks only the members its templates use: the `…Store`, `…Command`
and `WhitTrace` methods and their Swift argument labels, the snapshot
fields, and the payload, phase and outcome variants. Each message names the
file, the setting, the member and the generated file that uses it.

| When | Query build (`--query`, `whit query generate`) | Tracing helpers only |
| --- | --- | --- |
| No `uniffi.toml`, or only known settings that leave those members alone | Nothing | Nothing |
| `rename` or `exclude` changes one of those members | Error. Remove that entry | Warning. That language's helpers are skipped |
| An unknown key in the component's section for a generated language | Error. Remove it, or update Whit for a newer UniFFI | Warning. That language's helpers are skipped |
| A value of the wrong type, such as `omit_argument_labels = "yes"`, which UniFFI also rejects | Error | Warning. That language's helpers are skipped |
| A section for another language, such as `[bindings.python]` | Nothing | Nothing |

Unknown keys are refused because UniFFI ignores keys it does not know, so a
setting from a newer UniFFI could change the API without Whit noticing.
