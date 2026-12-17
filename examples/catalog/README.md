# Catalog bridge

A small Rust prefix search with Swift and Kotlin clients. This standalone Cargo workspace keeps UniFFI and its generator out of the core dependency graph.

## Run the contract checks

For Swift, install Rust and Swift 6. For Kotlin with Compose, run `gradle -p query/kotlin build` from the repository root with Rust, Gradle 8.14.3 and JDK 17 or 21. This generates the bindings and executes both the JVM client and a headless Compose lifecycle check. The standalone Kotlin script uses the Kotlin CLI, JDK and [JNA](https://github.com/java-native-access/jna). From this directory run either check separately or omit the argument to run both.

```sh
bash check.sh swift
COROUTINES_JAR=/path/to/kotlinx-coroutines-core-jvm.jar JNA_JAR=/path/to/jna.jar bash check.sh kotlin
```

The script builds a host library, generates temporary bindings with the locked UniFFI version, compiles the clients, and runs them against the library. Tested on Linux with Swift 6.2, Kotlin 2.2.21, JDK 21, kotlinx-coroutines-core-jvm 1.10.2 and JNA 5.18.1. These checks exercise the language boundary. They do not launch a mobile UI.

## Ownership and delivery

A catalog shares cached searches. Each search handle owns a separate observer. The first checks drive work synchronously to control completion order. The reactive checks consume the generated models. The following rules apply if implementing a custom driver. In an app, invoke `runOne` on a background worker and schedule the next deadline with `wakeAfterMs`. Recompute the deadline whenever demand changes.

Use one dispatcher per catalog to drain `takeChanged` and route tokens to live handles. A token tells a view to read its latest snapshot. Always pass the revision of the array the view actually has, or null if it has none.

| Result | Consumer action |
| --- | --- |
| Missing | Clear the current value. |
| Unchanged | Reuse the local array and apply the new state flags. |
| Updated | Replace the array, including when the new array is empty. |

Apply snapshots in order on each consumer. Call `unsubscribe` when the view closes. A read after detaching returns no snapshot. Releasing the last handle also detaches its observer.

## Bidirectional paging

The [feed](src/feed.rs) generates integer keys on demand. Both [Swift](swift/Paging.swift) and [Kotlin](kotlin/Paging.kt) simulate visible ranges from the first row to the last of 10,000 rows and back. Each host receives no more than 250 rows at once. Only the Rust pager decides when and where to fetch. A real list should report a new half-open visible range when its visible row indices change, together with the revision of the displayed array. Preserve the visible row's stable ID and pixel offset when replacing the array.

These are host checks. They exercise the FFI transport and observer lifecycle without measuring scrolling performance or validating pixel offsets.

## Define a query

Use the dependencies in [Cargo.toml](Cargo.toml) and call `uniffi::setup_scaffolding!()` once in the host crate. Apply `#[whit_query_uniffi::query(Search)]` to a synchronous module-level function that takes one owned key and returns an explicit `Result<Value, Error>`. Use a record for multiple key fields. Keys must implement Clone, Eq and Hash. Values must implement Clone and PartialEq. Errors must implement Clone. Use thread-safe UniFFI-compatible types throughout.

- `SearchStore::new(idle_limit)` uses the annotated function.
- `SearchStore::with_reader(idle_limit, reader)` lets a Rust factory inject a closure capturing its own connection or session. Keep the captured resources scoped to that account.
- `SearchStore::invalidate(key)` refreshes one key. Use `refresh()` for the entire store.
- `SearchSnapshot.error` carries the typed error. A failed search can still show the previous successful results.

Use a unique type prefix for every macro invocation. The generated bridge assumes the crate names whit_query and uniffi. Fallible reads must return errors rather than panic across the language boundary.

## Notify related queries

Declare dependencies with `reads = [Products, Languages]`. Marker types identify collections without requiring a database. Create one `ChangeBus` per session and retain the registrations. Readers of multiple changed collections receive one refresh per commit. Use a wake callback that schedules work on the appropriate driver. Do not capture a strong reference to its owner if that owner also retains the registration.

```rust
let bus = whit_query::changes::ChangeBus::default();
let searches = SearchStore::new(8);
let pages = feed::FeedStore::new(2);
let search_listener = searches.listen(&bus, wake_search);
let page_listener = pages.listen(&bus, wake_pages);
bus.commit(|batch| {
    batch.mark::<Products>();
    batch.mark::<Languages>();
    transaction.commit()
})?;
```

The closure must commit before returning success. An error suppresses notification. With an existing transaction manager, call `bus.changed::<Products>()` after the commit. Use the item selectors in [writes.rs](src/writes.rs) for typed per-key invalidation.

## Generate a paged store

`#[whit_query_uniffi::infinite_query(Feed, cursor = row_key, limit = 250, margin = 15, reads = [Products])]` takes a function from `Request<Filter, Cursor>` to `Result<Window<Row>, Error>`. The cursor function accepts a borrowed row and returns its stable, unique sort key. The filter, row, and error cross UniFFI. The optional initial cursor also crosses UniFFI through observeAt.

Call `FeedStore.observe` for each list. Report half-open visible ranges with the revision of the displayed array. A true return means the request changed and the driver should wake. Use the updated rows when present. Otherwise reuse the current rows if the revision matches. Handle source and invalid-window errors separately. See the [integration tests](src/lib.rs) for shared loads and invalidation.

To compile the Compose sample during the Kotlin check, also set COMPOSE_PLUGIN to the Kotlin Compose compiler plugin jar and COMPOSE_CLASSPATH to a colon-separated set of Compose JVM jars. The check uses JVM target 17. The verified combination uses kotlin-compose-compiler-plugin-embeddable 2.2.21 and JetBrains Compose 1.8.2 desktop jars for runtime, runtime-saveable, foundation, foundation-layout, ui, ui-unit, and ui-geometry. The classpath must include the Lifecycle, collection, atomicfu, and Swing dispatcher dependencies listed in query/kotlin/build.gradle.kts. The test executes the Flow and pager integration on the JVM. It does not start a window.

On macOS, use Xcode 16 or later to compile the SwiftUI view. On Linux, the SwiftUI declarations are excluded and the driver, model, and FFI tests still run.

## Compare generated and direct calls

[Device sample projects](mobile) use a searchable, editable fixture shared by both hosts. Run `WHIT_BENCH=1 bash check.sh both` with the dependencies above to compare direct manualWindow calls against observeAt, runOne, snapshot and unsubscribe. The script builds the Rust library in release mode and optimizes Swift. The Kotlin path runs on the JVM with JNA.

Both paths call the same in-memory reader, alternate order and compare every returned row. After 20 warmups each path times 100 windows of 250 records. Reported microseconds include the binding and host conversion. Each path must perform exactly one source read per window. This microbenchmark excludes reactive dispatch, UI rendering and scrolling. The separate functional checks prepend ten rows, verify the anchor, confirm unchanged payload omission and search the updated collection.
