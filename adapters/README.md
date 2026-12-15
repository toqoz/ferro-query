# Host drivers

Use one driver per Rust store. Each driver drains observer tokens, reads complete values on background workers, and sleeps until the next deadline or an explicit wake. After changing a key, invalidating data, prefetching, or resuming a store, call the driver's wake method. Do the same from any independent writer.

The driver schedules one read at a time. Mutating the Rust subscription directly while a read runs lets the scheduler skip obsolete keys. A slow blocking read still occupies the worker. Isolate unrelated slow sources in separate stores.

## Swift

Add [QueryDriver.swift](swift/QueryDriver.swift) to your target. The [example model](../examples/catalog/swift/Reactive.swift) creates a fresh observer for each task lifetime and applies complete values on the main actor. On SwiftUI platforms with Observation support, keep the model in view state and call it from a task.

```swift
TextField("Search", text: $model.prefix)
    .task { await model.run() }
```

Use a bindable model for the text field. Keep the subscription handle alive while consuming its stream. Terminating the stream detaches the observer. The stream buffers only the newest complete state.

## Kotlin

Add [QueryDriver.kt](kotlin/QueryDriver.kt) and kotlinx-coroutines-core to your target. The [example](../examples/catalog/kotlin/Reactive.kt) accepts a StateFlow of input text and returns a cold Flow. Share it in a view model if multiple views need the same observer.

```kotlin
val results = catalog.searches(driver, input)
    .stateIn(viewModelScope, SharingStarted.WhileSubscribed(), null)
```

In Compose, collect results with collectAsStateWithLifecycle. Cancel collectors before closing the underlying store. Stop the driver when its owner is destroyed. Cancellation detaches the observer even when its last search is still running.

Run the [host checks](../examples/catalog) to exercise both drivers without a mobile SDK.
