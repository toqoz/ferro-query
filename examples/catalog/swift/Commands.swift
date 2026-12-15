#if canImport(SwiftUI) || FERRO_OBSERVATION
import Dispatch
import Observation
#endif

@MainActor
func checkCommands() async throws {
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
    #if canImport(SwiftUI) || FERRO_OBSERVATION
    let changes = DispatchSemaphore(value: 0)
    _ = withObservationTracking { add.isRunning } onChange: { changes.signal() }
    #endif
    let name = try await add(" Rust ")
    #if canImport(SwiftUI) || FERRO_OBSERVATION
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
    try await remove("Rust")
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
