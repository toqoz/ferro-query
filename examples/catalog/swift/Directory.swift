import Foundation

func checkDirectory() {
    let session = CatalogSession.demo()
    let store = session.directory()
    let count = ProcessInfo.processInfo.environment["FERRO_BENCH"] == "1" ? 120 : 4
    var manual: [UInt64] = []
    var managed: [UInt64] = []
    for i in 0..<count {
        let anchor = UInt32(100500 + i * 67)
        var expected: [ProductRow] = []
        var actual: [ProductRow] = []
        for path in [i % 2, 1 - i % 2] {
            let start = DispatchTime.now().uptimeNanoseconds
            if path == 0 {
                expected = session.manualWindow(filter: "", anchor: anchor).items
                manual.append(DispatchTime.now().uptimeNanoseconds - start)
            } else {
                let view = store.observeAt(filter: "", anchor: anchor)
                precondition(store.runOne())
                let frame = view.snapshot(applied: nil)!
                actual = frame.updated!.items
                view.unsubscribe()
                managed.append(DispatchTime.now().uptimeNanoseconds - start)
            }
        }
        precondition(actual == expected && actual.count == 250)
    }
    precondition(session.sourceReads() == UInt64(count * 2))
    if count == 120 {
        for (path, samples) in [("manual", manual), ("generated", managed)] {
            let t = samples.dropFirst(20).sorted()
            print("Swift \(path) p50/p95/p99 us: \(t[49]/1000)/\(t[94]/1000)/\(t[98]/1000)")
        }
    }
    let view = store.observeAt(filter: "", anchor: 100500)
    precondition(store.runOne())
    let initial = view.snapshot(applied: nil)!
    let index = initial.updated!.anchorIndex!
    _ = view.visible(revision: initial.revision!, start: index, end: index + 10)
    guard case .success = session.prepend().runCommand(input: 10) else { fatalError() }
    precondition(store.runOne())
    let after = view.snapshot(applied: nil)!.updated!
    precondition(after.items[Int(after.anchorIndex!)].id == 100500)
    precondition(view.snapshot(applied: after.revision)!.updated == nil)
    view.setFilter(filter: "New ")
    let pending = view.snapshot(applied: after.revision)!
    precondition(pending.previous && pending.updated == nil)
    Thread.sleep(forTimeInterval: Double(store.wakeAfterMs()!) / 1000)
    precondition(store.runOne() && view.snapshot(applied: nil)!.updated!.items.count == 10)
    view.unsubscribe()
    print("Swift directory comparison passed")
}

@MainActor
func checkManualModel() async throws {
    let session = CatalogSession.demo()
    let manual = ManualDirectory(session)
    let model = manual.observed()
    let task = Task { await model.run() }
    let deadline = ContinuousClock.now + .seconds(5)
    func wait(_ condition: () -> Bool) async throws {
        while !condition() {
            precondition(ContinuousClock.now < deadline)
            try await Task.sleep(for: .milliseconds(1))
        }
    }
    try await wait { model.revision != nil }
    let first = model.revision!
    model.visible(revision: first, range: 230..<240)
    try await wait { model.revision != first }
    let id = model.data![125].id
    model.visible(revision: model.revision!, range: 125..<135)
    let second = model.revision!
    manual.refresh()
    try await wait { model.revision != second }
    precondition(model.data![model.window!.anchorIndex!].id == id)
    model.key = "Product 109999"
    try await wait { model.data?.count == 1 }
    task.cancel()
    await task.value
    print("Swift manual list passed")
}
