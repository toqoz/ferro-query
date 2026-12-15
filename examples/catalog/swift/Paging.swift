@MainActor
func checkPaging() async throws {
    let store = FeedStore(idleLimit: 0)
    let queries = FeedQueries(store)
    let anchored = queries.observed(10_000, anchor: 500)
    let load = Task { await anchored.run() }
    let limit = ContinuousClock.now + .seconds(5)
    while anchored.data == nil {
        precondition(ContinuousClock.now < limit)
        try await Task.sleep(for: .milliseconds(1))
    }
    precondition(anchored.data![anchored.window!.anchorIndex!] == 500)
    load.cancel()
    await load.value
    let feed = queries.observed(10_000)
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

@MainActor
func checkForward() async throws {
    let store = RecentStore(idleLimit: 1)
    let model = RecentQueries(store).observed(225)
    let task = Task { await model.run() }
    let deadline = ContinuousClock.now + .seconds(5)
    var revision: UInt64?
    var end: UInt32 = 0
    while end < 225 {
        precondition(ContinuousClock.now < deadline)
        guard let rows = model.data, let current = model.revision, current != revision else {
            try await Task.sleep(for: .milliseconds(1))
            continue
        }
        end = min(end + 50, 225)
        let start = end > 150 ? ((end - 1) / 50 - 2) * 50 : 0
        precondition(rows == Array(start..<end))
        revision = current
        if end < 225 { model.visible(revision: current, range: (rows.count - 1)..<rows.count) }
    }
    precondition(store.edgeWaits() == 4 && model.window?.hasAfter == false)
    task.cancel()
    await task.value
    print("Swift continuation tokens passed")
}
