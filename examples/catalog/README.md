# Catalog bridge

A small Rust prefix search with Swift and Kotlin clients. This standalone Cargo workspace keeps UniFFI and its generator out of the core dependency graph.

## Run the contract checks

On Linux or macOS, install Rust, Swift, a JDK, the Kotlin CLI, and [JNA](https://github.com/java-native-access/jna). From this directory run either check separately or omit the argument to run both.

```sh
bash check.sh swift
COROUTINES_JAR=/path/to/kotlinx-coroutines-core-jvm.jar JNA_JAR=/path/to/jna.jar bash check.sh kotlin
```

The script builds a host library, generates temporary bindings with the locked UniFFI version, compiles the clients, and runs them against the library. Tested on Linux with Swift 6.2, Kotlin 2.2.21, JDK 21, kotlinx-coroutines-core-jvm 1.10.2 and JNA 5.18.1. These checks exercise the language boundary. They do not launch a mobile UI.

## Ownership and delivery

A catalog shares cached searches. Each search handle owns a separate observer. The first checks drive work synchronously to control completion order. The reactive checks use the shared drivers. In an app, invoke `runOne` on a background worker and schedule the next deadline with `wakeAfterMs`. Recompute the deadline whenever demand changes.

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
