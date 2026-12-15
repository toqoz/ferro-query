struct PageState: Sendable {
    let rows: FeedRows?
}

func checkPaging() async {
    let store = FeedStore(idleLimit: 0)
    let feed = store.observe(filter: 10_000)
    let driver = QueryDriver(runOne: { store.runOne() }, wakeAfterMs: { nil },
                             takeChanged: { store.takeChanged() })
    let subscription: Subscription<PageState> = driver.observe(token: feed.token(), read: { last in
        guard let snapshot = feed.snapshot(applied: last?.rows?.revision) else { return nil }
        precondition(snapshot.error == nil)
        return PageState(rows: snapshot.updated ?? last?.rows)
    }, release: { feed.unsubscribe() })
    defer { subscription.cancel() }
    var previous: FeedRows?
    var forward = true
    for await state in subscription.values {
        guard let rows = state.rows, rows.revision != previous?.revision else { continue }
        precondition(rows.items.count == 250)
        if let last = previous {
            let edge = forward ? last.items.last! : last.items.first!
            precondition(rows.items.contains(edge))
            precondition(forward ? rows.items.first! > last.items.first! : rows.items.first! < last.items.first!)
        }
        if !rows.hasAfter {
            precondition(rows.items.last == 9999)
            forward = false
        }
        if !forward && !rows.hasBefore {
            precondition(rows.items.first == 0)
            print("Swift paging passed")
            return
        }
        previous = rows
        let start: UInt32 = forward ? 230 : 5
        precondition(feed.visible(revision: rows.revision, start: start, end: start + 10))
        driver.wake()
    }
    preconditionFailure("Subscription ended before reaching both ends")
}
