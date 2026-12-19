# Whit

**Native everywhere.**

A toolkit for building local-first apps with shared Rust logic and platform-native interfaces.

Use Whit Query to share Rust data across SwiftUI and Jetpack Compose views. Use Whit SQLite on its own or connect it to Whit Query to refresh views after a write. Use Whit Restore to restore native navigation and screen state, with no Rust dependency.

The repository is organized by feature: [Query](query), [Restore](restore),
[SQLite](sqlite), [Sync](sync), [Tracing](tracing), and the [Whit CLI](cli). Cargo and Swift Package Manager
entry points remain at the repository root.

## Whit Build

[Whit Build](cli) compiles the requested Rust targets and reads
their UniFFI metadata to generate matching Swift and Kotlin bindings. It
supports plain UniFFI components and optional Whit Query models.

```sh
cargo install --locked --path cli
cd examples/catalog
whit build host --locked
```

Use `whit build android` or `whit build ios` with the appropriate toolchain.
See [Catalog's Gradle and Xcode setup](examples/catalog/mobile) for IDE builds.

## Whit Restore

Keep native navigation and choose which screen fields should survive
recreation. [SwiftUI](restore/swift) saves the app's navigation and per-visit
fields in a window checkpoint. [Compose](restore/kotlin) scopes Android
saved state to a session and supports custom containers and Navigation 3.
On both platforms a window restores after the system ends the app and starts
over after the user closes it. Neither library depends on Rust. Try the
[iOS restoration sample](examples/restore/ios) or the [Android editor](examples/catalog/mobile#try-android-restoration).

## Whit Sync

[Whit Sync](sync) stores outgoing changes and pull cursors in the same SQLite
database as application data. Drive deliveries with your own transport and
choose how to apply replies, retry ambiguous requests and handle conflicts.

## Whit Tracing

Follow a native action into a Rust command, see which database calls ran,
and distinguish an empty result from a cancelled or discarded read.
[Try the local example](tracing) or [export spans to OpenTelemetry](examples/otlp).
Query and SQLite instrumentation is opt-in.

## Whit Query

Views share cached results and in-flight reads while keeping their own search history. The Rust core has no default dependencies. The [catalog example](examples/catalog) connects it to Swift and Kotlin through UniFFI. The [host drivers](https://github.com/toqoz/whit/tree/main/query) deliver results via AsyncStream and Flow. [SwiftUI](examples/catalog/swift/CatalogView.swift) and [Compose](examples/catalog/compose/CatalogList.kt) integrations are experimental. The API can change.

## Whit SQLite

[whit-sqlite](https://github.com/toqoz/whit/tree/main/sqlite) provides migrations, pooled WAL snapshots, serialized writes, savepoints and table tracking. [whit-query-sqlite](https://github.com/toqoz/whit/tree/main/query/rust/whit-query-sqlite) connects committed changes to query stores. A generated store can learn read dependencies from SQL or check explicit declarations against actual statements.

See [testing upgrades and checking released migrations](https://github.com/toqoz/whit/tree/main/sqlite#testing-upgrades) for a file-based example with SQL and Rust steps.

Run `cargo run --locked -p whit-query-sqlite --example library` for a [working example](https://github.com/toqoz/whit/blob/main/query/rust/whit-query-sqlite/examples/library.rs). It writes through a command and refreshes an observed query without a manual invalidation.

## A Rust query with native bindings

The optional `whit-query-uniffi` macro generates the store, observer handle, snapshot, phase, and payload types. UniFFI turns those types into Swift and Kotlin bindings. The original function stays directly callable in Rust.

```rust,ignore
#[whit_query_uniffi::query(Search, reads = [Products, Languages])]
fn search(prefix: String) -> Result<Vec<String>, SearchFailure> {
    if prefix.chars().count() > 64 {
        return Err(SearchFailure::PrefixTooLong);
    }
    let prefix = prefix.to_lowercase();
    Ok(["R", "Ruby", "Rust", "Python", "Swift", "Kotlin"]
        .into_iter()
        .filter(|name| name.to_lowercase().starts_with(&prefix))
        .map(str::to_owned)
        .collect())
}
```

See the [complete setup](examples/catalog/src/lib.rs), [Swift model](examples/catalog/swift/Reactive.swift), and [Kotlin Flow](examples/catalog/kotlin/Reactive.kt). Use [infinite_query](examples/catalog/src/feed.rs) to generate the equivalent paging store and handle.

## Use a generated model

Whit Build generates models alongside the bindings when you enable Query. To generate models separately, use the same unstripped library as UniFFI and a dedicated output directory. Pass `--component CRATE` when a library contains multiple Whit components.

```sh
whit query generate path/to/library.so path/to/generated
```

Compile WhitModels.swift alongside the Swift bindings and link the WhitQuery package. Compile WhitModels.kt alongside the Kotlin bindings. Add WhitCompose.kt for Compose. See the [build script](examples/catalog/generate.sh) for a complete invocation. The generator targets UniFFI 0.33 with its default package and type naming. Custom renames and package overrides are not supported.

Create one SearchQueries per SearchStore and share it across views. On SwiftUI, create each model in view state, bind its key, and let a view task own the subscription.

```swift
@State private var search: SearchModel

init(queries: SearchQueries) {
    _search = State(initialValue: queries.observed("", debounceMs: 30, keepPrevious: true))
}

var body: some View {
    @Bindable var input = search
    List(search.data ?? [], id: \.self) { Text($0) }
        .searchable(text: $input.key)
        .task { await search.run() }
}
```

In Compose, the generated extension creates the native subscription at STARTED, closes it on stop or removal from composition, and opens a fresh one on restart.

```kotlin
val results = searches.rememberQuery(text, debounceMs = 30u, keepPrevious = true, itemKey = { it })
LazyColumn {
    items(results.data.orEmpty(), key = { it }) { Text(it) }
}
```

Read data and progress in separate views to isolate status changes. The adapters track the last applied data revision. Updated status, errors, and previous-data flags do not overwrite an unchanged array. For lists with stable keys, Kotlin also retains equal row objects across moves. See the [adapter guide](https://github.com/toqoz/whit/tree/main/query) for ownership, paging and Android dependencies.

## Write through a command

Declare the collections a successful write changes. The optional first argument is a shared Rust context. Only the owned input crosses the native boundary.

```rust,ignore
#[whit_query_uniffi::command(writes = [Products])]
fn add_product(db: &Inventory, name: String) -> Result<String, WriteFailure> {
    db.insert_and_commit(name)
}

// Set up once per session. Both stores declare reads = [Products].
let bus = ChangeBus::default();
searches.connect(&bus);
feeds.connect(&bus);
let add = AddProductCommand::new(&bus, inventory.clone());
```

Return the shared command handle from your session. For a function taking only the input, use `new(&bus)`. Return `Ok` only after commit. The command publishes one change batch and wakes matching stores. Observers reread in the background, so command completion does not imply the new snapshot has arrived. An error publishes nothing. Calling the original Rust function directly bypasses the gate and notifications.

```swift
let add = AddProductAction(session.add())
let saved = try await add("Rust")
```

Swift generates an observable main-actor action with `isRunning`, `error`, and typed throws (`.busy` or `.failed(reason)`). Keep the action in view state or a longer-lived owner.

```kotlin
val add = command.rememberAction()
val running by add.isRunning.collectAsState()
val scope = rememberCoroutineScope()
Button(enabled = !running, onClick = { scope.launch { add("Rust") } }) {
    Text("Add")
}
```

Kotlin actions expose `isRunning` and `error` as StateFlows and return a sealed outcome. Outside Compose, construct `AddProductAction(command)` directly. The owner must close the Kotlin command handle after its callers finish. Once a blocking write begins, cancelling a UI task cannot roll it back. Committed changes still reach other observers.

Commands default to `concurrency = serial`. Concurrent calls run in FIFO order of arrival at the Rust handle. Native tasks may reach Rust in a different order than the taps that created them. With `key = product_id`, the selector receives the borrowed input and each distinct ID can run independently. Use `concurrency = reject` for duplicate-submit protection or `concurrency = parallel` for unrestricted overlap. Recursive entry on the same serial lane returns Busy. Waiting occupies a worker, so keep blocking calls off the UI thread. Serialization provides no deduplication or retries. Each action tracks its own pending calls and displays the most recently started call's error. Each caller gets its own outcome.

To serialize several operations on the same item, build the commands on one `whit_query::command::Lanes<K>`. Write `#[command(writes = [Drafts], key = draft_id, lanes = DraftId)]`, and `new` takes `&Lanes<DraftId>` after the bus. Calls with equal keys share one FIFO across all those commands, and each command keeps its own policy, so a `reject` autosave and a `serial` post can share a draft. A command called from inside another command on the same lane and thread returns Busy. Work handed to another thread that enters the held lane waits forever, and nested calls into different lanes can wait on each other, so keep shared logic in plain functions. A lane orders writes but does not make a late write harmless: a save queued behind a delete still runs. Lanes live in process memory only. `parallel` commands take no lanes.

Add `export = false` for a command that only Rust calls. It generates the same Rust API without UniFFI, so its input and error need no UniFFI types and no native action is generated. Rust callers match `Failed { reason }` against the error type itself.

See the [session implementation](examples/catalog/src/writes.rs) and the [Swift](examples/catalog/swift/Commands.swift) and [Kotlin](examples/catalog/kotlin/Commands.kt) checks for both value and unit results.

### Item dependencies

Implement `changes::Collection` with an associated `Id` for a marker type. Use `#[query(Detail, reads = [Products], item = product_id)]` and `#[command(writes = [Products], item = renamed)]`. Selectors take a borrowed key or input and return the collection ID. A matching item wakes its detail and all lists reading the collection. A collection-wide write reaches every detail. Use `batch.mark_item::<Products>(id)` to publish the same change from a transaction. See [the rename example](examples/catalog/src/writes.rs).

### Presentation and workers

Use `details.observed(id, placeholder: summary)` in Swift or `details.rememberQuery(id, placeholder = summary)` in Compose. The placeholder is local to the observer, carries no cache revision and is identified by `isPlaceholderData`. The first live value replaces it. A startup failure can leave it visible alongside an error. Use a separate model for each detail identity.

The generated drivers default to two concurrent reads per store. Pass `parallelism` to the Queries constructor to change this bound. To use an async Rust reader, add `block_on = path_to_executor` to `query` or `infinite_query`. The app provides a function taking the future and returning its output. For example, a multi-thread runtime can drive it on a native read worker. The executor must make progress on that worker and supply any required I/O runtime. Each pending call occupies a worker. The core has no runtime dependency.

### Before the data source is ready

A paged query accepts a local list placeholder. The deferred forms can start restoring a small preview before opening a session. The application chooses the persistence format and account boundary. Dispose the model on account changes and clear its stored preview on sign-out. Never use unverified cached data as authorization.

```swift
let model = DirectoryModel(key: "", restore: { await cache.loadRows() }) { key in
    let queries = try await app.readyDirectory()
    return queries.observed(key)
}
```

```kotlin
val rows = deferredQuery(restore = { cache.loadRows() }) {
    app.readyDirectory().observe("", ranges) { it.id.toLong() }
}
```

Restoration and connection can finish in either order. A live revision wins over the placeholder. Inspect `startupError` separately from a query failure. Run the model again or recollect the flow to retry connection. Keep disk I/O off the main actor and use a dedicated preview per session and filter. See [Swift](examples/catalog/swift/Startup.swift) and [Kotlin](examples/catalog/kotlin/Startup.kt).

Both query macros accept `keep_previous`, `debounce_ms` and `loading_delay_ms`. Paged lists retain the previous window by default. Ordinary queries opt in. The default debounce is 0 ms and the loading delay is 150 ms. Native arguments override these per observer. The [directory](examples/catalog/src/directory.rs) sets an 80 ms debounce. Compose keeps the handle while the filter changes. A previous window cannot drive pagination for a new filter.

## Try it

```sh
cargo run -p whit-query --example search
```

The [example](query/rust/whit-query/examples/search.rs) simulates typing `r`, `ru`, `rus`, and `rust` while one worker is busy. It runs two searches.

```text
Searching for r
Searching for rust
Visible results: ["Rust"]
```

The scheduler derives work from current subscriptions. When a worker becomes available, obsolete requests have already disappeared. If another view still needs `ru`, that request remains eligible. A fast worker can handle every edit. Set a debounce interval to wait for a pause in typing.

## Observe a query

```rust
use whit_query::{Options, Store};
use std::time::{Duration, Instant};

let mut store = Store::<&str, Vec<String>, String>::new(16);
let now = Instant::now();
let view = store.observe("ru", Options {
    debounce: Duration::from_millis(100),
    keep_previous: true,
}, now);

let job = store.take_ready(now).unwrap();
assert_eq!(*job.key(), "ru");
store.complete(job, Ok(vec!["Ruby".into(), "Rust".into()]));

store.switch(view, "rust", now);
let snapshot = store.snapshot(view, now).unwrap();
assert!(snapshot.previous);
assert_eq!(store.next_deadline(), Some(now + Duration::from_millis(100)));
store.unsubscribe(view);
```

A store owns one cache for one result type and one account. Create a fresh store when switching accounts. Include every input that affects a result in its key. The constructor bounds idle cached keys. Live subscriptions and running jobs are additional.

- **Initial loads** are immediate. Debounce applies to uncached key changes. A cached value is available immediately.
- **Previous data** belongs to each observer. Set `keep_previous = false` on a paged query or call `set_filter_with` with `Options::default()` to clear rows on a filter switch. A new observer cannot inherit another view's previous results.
- **Refreshes** preserve the last success on error. An equal result keeps its data revision. Invalidate to retry a failed request.
- **Invalidation** advances the key's generation. Each key has at most one running reader. When writes overtake it, an observed key can display a successful sample while the next read remains queued. Obsolete errors are ignored. A false return from complete means the sample did not satisfy the latest generation. Call `discard` to remove all cached values and prevent in-flight results from restoring them. Detach old views when a session ends. Use `changed` with a collection or item read set after a successful commit, or match keys directly with `invalidate`.

## Prefetch on intent

Call `store.prefetch(key, now)` when a user is likely to open a view. Attaching an observer promotes a queued read to ordinary visible demand. If a worker has already started the read, the observer shares that job. If the read finished, the observer gets the cached value immediately.

Speculation runs after missing results and visible refreshes. The idle limit independently bounds the prefetch queue and idle cache. New speculative requests displace the oldest queued requests when full. Use `cancel_prefetch(&key)` to withdraw a queued hint or signal an in-flight speculative reader. Attaching an observer protects the job from speculative cancellation.

Workers can poll `job.cancellation()` with Acquire ordering. The flag is set when the last observer switches away or unsubscribes, or the store discards its data. Invalidation alone leaves the read running. The SQLite adapter passes this flag to its reader pool and SQLite progress handler. Always return the job. A cancelled error leaves the key eligible for renewed demand and a successful result can still populate the cache unless fenced by discard.

## Drive the store

The host owns time, worker capacity, and I/O. Serialize mutations to the store. Run user code and I/O outside its lock.

1. Call `take_ready(now)` only when a worker is free. Missing values take priority over refreshes. Each key has at most one outstanding job. If a read needs another pass, it rejoins behind same-priority keys already waiting when it finishes, including keys invalidated during the read. Repeated invalidations preserve a waiting key's place.
2. Return every job to its originating store with `complete`, including failures. Switching keys drops queued demand. Already running work can finish and populate its own cache entry.
3. Drain `take_changed()` for coalesced observer IDs. Read the latest `snapshot` on delivery. Compare its data revision to the value the consumer actually holds before copying data across a language boundary.
4. Recompute `next_deadline()` after mutations. Arm a single timer for future work. When all workers are busy, wait for a completion. A paused store dispatches no new work.
5. Unsubscribe when the view closes. A late notification for a detached observer resolves to `None`.

### Admission and failure recovery

Stores connected to the same ChangeBus share a four-reader budget by default. Use `ChangeBus::with_capacity(n)` to configure it or `store.share_workers(&bus)` to participate without automatic invalidation. Ready missing values outrank refreshes, which outrank prefetch. One slot is reserved for missing values when capacity exceeds one. Already running reads continue. A waiting worker rechecks demand before claiming work.

Generated readers catch unwinding panics, release the key and set `readerPanicked`. Invalidate to retry. A process built with panic = abort cannot recover from a panic. Custom drivers must return each job through complete or reader_panicked. The latest worker time is available from `lastReadUs()`. Direct Store tests can inject completion time via `complete_at`.

## Bidirectional paging

[Pager](query/rust/whit-query/src/paging.rs) tracks a separate viewport for each observer. It requires a seekable source with a stable total order. Include a unique tie breaker in the cursor. To display descending keys, use Rust's `Reverse` in the cursor.

```rust
use whit_query::paging::{Pager, Viewport};
use std::time::Instant;

let mut pages = Pager::<(), u32, u32, ()>::new(
    250.try_into().unwrap(), 15, 0, |row| *row
);
let now = Instant::now();
let view = pages.observe((), None, now);
let job = pages.take_ready(now).unwrap();
let cursor = job.key().anchor.unwrap_or(0);
let rows = job.key().collect((0..cursor).rev(), cursor..10_000);
pages.complete(job, Ok(rows));

let revision = pages.snapshot(view, now).unwrap().data_revision.unwrap();
assert_eq!(pages.visible(view, revision, 230..240, now), Viewport::Shifted);
assert_eq!(pages.next_deadline(), Some(now));
pages.unsubscribe(view);
```

Report visible indices against the revision currently displayed. When the viewport nears an edge the pager requests another bounded window around its midpoint. Size the window to fit the largest viewport plus a margin on each side. A refresh first rereads the same range. Unchanged rows keep their revision. If edits move the visible row outside that range, the affected observer seeks again. Rust consumers can call `restoration_index` for the visible row or its successor, independent of the shared fetch anchor. Native snapshots carry this index with updated rows. A stale notification cannot shift a newer window.

Each active observer can retain a window. The idle cache limit applies separately. A shift may reread overlapping rows in one consistent snapshot. Pass `anchor` to the generated observed or observe factory to start near a stable key. The store exposes `edgeWaits()` for counting reports at nonterminal boundaries while the next window is unavailable. Repeated reports for the same pending revision count once.

### Forward-only tokens

Use `#[infinite_query(Recent, forward = 3, limit = 50, margin = 10)]` for an endpoint returning `Result<ForwardPage<Row, Token>, Error>`. The [example](examples/catalog/src/feed.rs) uses an opaque string token in `Request::anchor`. A missing next token ends the list. Return unique, nonoverlapping rows and an advancing token. A repeated immediate token, over-limit response or empty nonterminal page fails without replacing visible rows.

Here 3 is the number of pages retained per active observer. Earlier pages are discarded. A filter change starts a new chain. Refresh restarts at the head, including after an error. There is no random seek or restoration outside the retained rows.

### Bounded list reads

[Seek](query/rust/whit-query/src/window.rs) builds a window around a stable, unique sort key. Provide two lazy iterators from the same consistent read, one in reverse order before the key and one in forward order from the key. The helper consumes at most the requested count plus two boundary probes. When the anchor disappears, its successor takes its place, falling back to the last predecessor.

The source owns ordering, uniqueness, and snapshot consistency. The helper bounds iterator consumption. Database scan cost depends on the query and indexes. The [mobile samples](examples/catalog/mobile) include a device checklist for scroll restoration.

## Development

The Rust workspace requires Rust 1.91 or newer. CI runs the Rust checks on
the declared minimum version and the latest stable toolchain.

```sh
bash check.sh
```

This checks migration history, runs the upgrade example, checks formatting, Clippy and Rust tests for both workspaces, and builds a standalone UniFFI fixture with Whit Build. The scripts use Python 3 and Git. Set up the [catalog dependencies](examples/catalog) and run `HOST_CHECKS=both CHECK_RUNS=10 bash check.sh` to exercise the Swift and Kotlin clients ten times each. Core tests use explicit timestamps and controlled completion order. No network service or mobile SDK is required.

## Packages and measurements

- Use path dependencies on `query/rust/whit-query` and `query/rust/whit-query-uniffi` for Rust. Whit Build uses `whit-query-bindgen` to generate the models.
- Add the root Swift package and choose WhitQuery, WhitRestore or both. Run `swift test` to check restoration.
- Run `gradle -p restore/kotlin check jar` for the standalone Compose restoration library.
- Build the Kotlin/JVM library with `gradle -p query/kotlin build`. Its Compose integration requires a compatible Compose runtime and foundation in the host. See [host setup](query/README.md).

Run `cargo bench -p whit-query --bench window` to compare a manual bounded read loop with Pager over 10,000 visible-row changes. Both use the same in-memory source, cursor, output type and margin. The harness checks the number of source reads, total rows and a checksum before timing. It alternates execution order, discards ten warmups and reports 100 samples per path. This measures CPU work in Rust only. Device input latency, native allocations, FFI copies, rendering and frame times require a separate application benchmark.

## License

Whit is available under either the [MIT License](https://github.com/toqoz/whit/blob/main/LICENSE-MIT)
or the [Apache License, Version 2.0](https://github.com/toqoz/whit/blob/main/LICENSE-APACHE), at your option.
Third-party dependencies retain their own licenses.
