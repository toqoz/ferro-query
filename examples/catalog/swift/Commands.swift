import Dispatch
#if canImport(SwiftUI) || WHIT_OBSERVATION
import Observation
#endif

private final class CommandLog: WhitLogSink {
    let observed = DispatchSemaphore(value: 0)
    let custom = DispatchSemaphore(value: 0)
    func writeLine(line: String) {
        if line.contains("catalog.rename") && line.contains("RenameProductCommand") {
            observed.signal()
        }
        if line.contains("operation=\"catalog.count\"") && line.contains("catalog_core") {
            custom.signal()
        }
    }
}

private actor BackgroundWorker {
    private var calls = 0

    func check() async {
        precondition(WhitTracing.current == nil)
        await WhitTracing.withSpan("catalog.worker") {
            await Task.yield()
            calls += 1
            precondition(WhitTracing.current != nil)
        }
        precondition(calls == 1 && WhitTracing.current == nil)
    }
}

@MainActor
func checkCommands() async throws {
    let log = CommandLog()
    precondition(installWhitTracing(detailed: false, targets: ["catalog_core"], sink: log))
    await Task.detached {
        await WhitTracing.withSpan("catalog.background") {
            await Task.yield()
            precondition(WhitTracing.current != nil)
        }
        precondition(WhitTracing.current == nil)
        await BackgroundWorker().check()
    }.value
    let session = CatalogSession()
    let search = SearchQueries(session.searches()).observed("")
    let feed = FeedQueries(session.feeds()).observed(0)
    let add = AddProductAction(session.add())
    let remove = RemoveProductAction(session.remove())
    let a = Task { await search.run() }
    let b = Task { await feed.run() }
    func expect(_ names: [String], _ ids: [UInt32]) async throws {
        let end = ContinuousClock.now + .seconds(5)
        while search.data != names || feed.data != ids {
            precondition(ContinuousClock.now < end, "Timed out waiting for command updates")
            try await Task.sleep(for: .milliseconds(5))
        }
    }
    try await expect([], [])
    #if canImport(SwiftUI) || WHIT_OBSERVATION
    let changes = DispatchSemaphore(value: 0)
    _ = withObservationTracking { add.isRunning } onChange: { changes.signal() }
    #endif
    let name = try await add(" Rust ")
    #if canImport(SwiftUI) || WHIT_OBSERVATION
    precondition(changes.wait(timeout: .now()) == .success)
    #endif
    precondition(name == "Rust" && !add.isRunning)
    try await expect(["Rust"], [1])
    do {
        _ = try await add("Rust")
        preconditionFailure("Expected duplicate")
    } catch AddProductActionError.failed(.duplicate) {
        precondition(add.error == .duplicate && !add.isRunning)
    }
    let details = DetailQueries(session.details())
    details.setPaused(true)
    let detail = details.observed(1, placeholder: "Summary")
    precondition(detail.isPlaceholderData && detail.data == "Summary")
    let load = Task { await detail.run() }
    let deadline = ContinuousClock.now + .seconds(5)
    details.setPaused(false)
    while detail.data != "Rust" {
        precondition(ContinuousClock.now < deadline)
        try await Task.sleep(for: .milliseconds(1))
    }
    precondition(!detail.isPlaceholderData)
    let rename = RenameProductAction(session.rename())
    try await WhitTracing.withSpan("catalog.rename") {
        WhitTracing.event("submit")
        try await rename(Rename(id: 1, name: "Ruby"))
    }
    precondition(log.observed.wait(timeout: .now() + 5) == .success)
    let count = await WhitTracing.withSpan("catalog.count") {
        session.productCount(parent: WhitTracing.current)
    }
    precondition(count == 1 && log.custom.wait(timeout: .now() + 5) == .success)
    try await expect(["Ruby"], [1])
    while detail.data != "Ruby" {
        precondition(ContinuousClock.now < deadline)
        try await Task.sleep(for: .milliseconds(1))
    }
    load.cancel()
    await load.value
    try await remove("Ruby")
    try await expect([], [])
    _ = try await add("Swift")
    precondition(add.error == nil)
    try await expect(["Swift"], [2])
    a.cancel()
    b.cancel()
    await a.value
    await b.value
    print("Swift command updates passed")
}
