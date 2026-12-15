@MainActor
func checkPaging() async throws {
    let store = FeedStore(idleLimit: 0)
    let feed = FeedQueries(store).observed(10_000)
    let task = Task { await feed.run() }
    let deadline = ContinuousClock.now + .seconds(12)
    var previous: [UInt32]?
    var revision: UInt64?
    var forward = true
    while true {
        precondition(ContinuousClock.now < deadline, "Page did not arrive")
        guard let rows = feed.data, let info = feed.window, let rev = feed.revision, rev != revision else {
            try await Task.sleep(for: .milliseconds(1))
            continue
        }
        precondition(feed.error == nil && rows.count == 250)
        if let last = previous {
            let edge = forward ? last.last! : last.first!
            precondition(rows.contains(edge))
            precondition(forward ? rows.first! > last.first! : rows.first! < last.first!)
        }
        if !info.hasAfter {
            precondition(rows.last == 9999)
            forward = false
        }
        if !forward && !info.hasBefore {
            precondition(rows.first == 0)
            break
        }
        previous = rows
        revision = rev
        let start = forward ? 230 : 5
        feed.visible(revision: rev, range: start..<(start + 10))
    }
    feed.key = 3
    while feed.data != [0, 1, 2] {
        precondition(ContinuousClock.now < deadline)
        try await Task.sleep(for: .milliseconds(1))
    }
    task.cancel()
    await task.value
    store.refresh()
    precondition(!store.runOne())
    print("Swift paging passed")
}
