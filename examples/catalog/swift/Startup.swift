import Foundation

// The application owns the location, schema, and account boundary.
private func restoreRows(_ file: URL) async -> [UInt32]? {
    guard let bytes = try? Data(contentsOf: file), bytes.count <= 4096,
          let rows = try? JSONDecoder().decode([UInt32].self, from: bytes),
          rows.count <= 250, Set(rows).count == rows.count else { return nil }
    return rows
}

private enum StartupFailure: Error { case locked }

@MainActor
func checkStartup() async throws {
    let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: file) }
    try JSONEncoder().encode([UInt32(77)]).write(to: file, options: .atomic)
    let failed = FeedModel(key: 3, restore: { await restoreRows(file) }) { _ in throw StartupFailure.locked }
    await failed.run()
    precondition(failed.startupError != nil && failed.data == [77] && failed.isPlaceholderData)
    let store = FeedStore(idleLimit: 0)
    let pages = FeedQueries(store)
    let ready = AsyncStream<Void>.makeStream()
    let feed = FeedModel(key: 3, placeholder: [76], restore: { await restoreRows(file) }) { key in
        for await _ in ready.stream { break }
        return pages.observed(key, debounceMs: 80, keepPrevious: true)
    }
    precondition(feed.data == [76] && feed.isPlaceholderData)
    let task = Task { await feed.run() }
    let end = ContinuousClock.now + .seconds(5)
    func wait(_ done: () -> Bool) async throws {
        while !done() {
            precondition(ContinuousClock.now < end)
            try await Task.sleep(for: .milliseconds(2))
        }
    }
    try await wait { feed.data == [77] }
    precondition(store.observerCount() == 0)
    ready.continuation.finish()
    try await wait { feed.data == [0, 1, 2] && !feed.isPlaceholderData }
    pages.setPaused(true)
    feed.key = 5
    try await wait { feed.isPreviousData && feed.data == [0, 1, 2] }
    precondition(store.observerCount() == 1)
    pages.setPaused(false)
    try await wait { feed.data?.count == 5 && !feed.isPreviousData }
    task.cancel()
    await task.value

    let late = AsyncStream<Void>.makeStream()
    let live = FeedModel(key: 2, restore: {
        for await _ in late.stream { break }
        return [99]
    }) { pages.observed($0) }
    let running = Task { await live.run() }
    try await wait { live.data == [0, 1] }
    late.continuation.finish()
    await Task.yield()
    precondition(live.data == [0, 1] && !live.isPlaceholderData)
    running.cancel()
    await running.value
    print("Swift deferred startup and filter continuity passed")
}
