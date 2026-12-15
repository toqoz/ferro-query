# Host drivers

Use one driver per Rust store. Each driver drains observer tokens, reads complete values on background workers, and sleeps until the next deadline or an explicit wake. After changing a key, invalidating data, prefetching, or resuming a store, call the driver's wake method. Do the same from any independent writer.

The driver schedules one read at a time. Mutating the Rust subscription directly while a read runs lets the scheduler skip obsolete keys. A slow blocking read still occupies the worker. Isolate unrelated slow sources in separate stores.

## Swift

Use the Swift package or add all files in [swift](swift) to your target. The [example model](../examples/catalog/swift/Reactive.swift) creates a fresh observer for each task lifetime and applies complete values on the main actor. On SwiftUI platforms with Observation support, keep the model in view state and call it from a task.

```swift
TextField("Search", text: $model.prefix)
    .task { await model.run() }
```

Use a bindable model for the text field. Keep the subscription handle alive while consuming its stream. Terminating the stream detaches the observer. The stream buffers only the newest complete state.

## Kotlin

Add the sources in [kotlin](kotlin) and kotlinx-coroutines-core to your target. The [example](../examples/catalog/kotlin/Reactive.kt) accepts a StateFlow of input text and returns a cold Flow. Share it in a view model if multiple views need the same observer.

```kotlin
val results = catalog.searches(driver, input)
    .stateIn(viewModelScope, SharingStarted.WhileSubscribed(), null)
```

In Compose, collect results with collectAsStateWithLifecycle. Cancel collectors before closing the underlying store. Stop the driver when its owner is destroyed. Cancellation detaches the observer even when its last search is still running.

Run the [host checks](../examples/catalog) to exercise both drivers without a mobile SDK.

## Declarative views

The Swift package at the repository root exposes FerroQuery. Import it in your app and adapt the generated handle once as a QuerySession. The sample check script compiles the adapter sources directly. In a package-based application, import FerroQuery alongside the generated binding module.

- [QueryView](swift/SwiftUI.swift) binds a QueryModel to the view task on iOS 17 or macOS 14 and newer. Create the model once in @State. Change its key to reuse the current subscription.
- [InfiniteQueryList](swift/SwiftUI.swift) uses scroll visibility changes on iOS 18 or macOS 15 and newer. Pass a unique stable ID key path. Earlier systems can use QueryView and report the visible range manually.
- [collectAsQueryState](compose/FerroQuery.kt) collects a stable Flow in composition. For lifecycle-aware collection, use presented() directly with collectAsStateWithLifecycle.
- [collectAsLazyItems](compose/FerroQuery.kt) takes the same LazyListState and key function used by LazyColumn. The list must contain only data rows. Its source identity must change when the backing store or filter changes.

Both adapters expose the latest value immediately. The loading indicator defaults to a 150 ms delay. A second loading emission within the same read does not restart the timer. Finish or cancel the subscription to clear it. The search example excludes the debounce interval from loading time.

See the working [SwiftUI view](../examples/catalog/swift/CatalogView.swift) and [Compose functions](../examples/catalog/compose/CatalogList.kt). The host tests do not measure pixel offsets. Stable identity lets the platform keep a visible row across replacement, subject to the native layout engine.

## Build the JVM artifact

Use Gradle 8.14.3 and JDK 17 or 21. Run `gradle -p adapters build` from the repository root to create the binary and sources jars under adapters/build/libs. For a local consumer, `gradle -p adapters publishToMavenLocal` installs dev.ferro.query:ferro-query:0.1.0-SNAPSHOT. The host supplies Compose runtime and foundation. The build compiles against JetBrains Compose Desktop 1.8.2 and does not bundle a UI toolkit. For Android builds that need to compile against a particular Compose BOM, include the Kotlin and Compose source directories in the Android module instead.
