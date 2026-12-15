#if canImport(SwiftUI)
import Observation
#endif

struct ViewState: Sendable {
    let revision: UInt64?
    let items: [String]?
    let phase: SearchPhase
    let previous: Bool
    let error: SearchFailure?
}

extension SearchStore {
    func makeDriver() -> QueryDriver {
        QueryDriver(runOne: { self.runOne() }, wakeAfterMs: { self.wakeAfterMs() },
                    takeChanged: { self.takeChanged() })
    }
}

extension Search {
    func subscribe(on driver: QueryDriver) -> Subscription<ViewState> {
        driver.observe(token: token(), read: { old in
            guard let next = self.snapshot(applied: old?.revision) else { return nil }
            let items: [String]?
            switch next.payload {
            case .missing: items = nil
            case .unchanged: items = old?.items
            case .updated(let rows): items = rows
            }
            return ViewState(revision: next.revision, items: items,
                             phase: next.phase, previous: next.previous, error: next.error)
        }, release: { self.unsubscribe() })
    }
}

@MainActor
func searchModel(_ catalog: SearchStore, driver: QueryDriver, prefix: String,
                 delay: Duration = .milliseconds(150)) -> QueryModel<String, ViewState> {
    QueryModel(key: prefix, loadingDelay: delay, loading: {
        $0.phase == .queued || $0.phase == .fetching
    }) { key in
        let handle = catalog.observe(key: key, debounceMs: 30, keepPrevious: true)
        return QuerySession(subscription: handle.subscribe(on: driver), setKey: { next in
            handle.setKey(key: next)
            driver.wake()
        })
    }
}

@MainActor
func checkReactive() async throws {
    let catalog = SearchStore(idleLimit: 8)
    let model = searchModel(catalog, driver: catalog.makeDriver(), prefix: "ru")
    let task = Task { await model.run() }
    func expect(_ items: [String]) async throws {
        let end = ContinuousClock.now + .seconds(5)
        while model.value?.items != items || model.value?.previous == true {
            precondition(ContinuousClock.now < end, "Timed out waiting for search")
            try await Task.sleep(for: .milliseconds(5))
        }
    }
    try await expect(["Ruby", "Rust"])
    model.key = "rus"
    model.key = "rust"
    try await expect(["Rust"])
    model.key = "ru"
    try await expect(["Ruby", "Rust"])
    task.cancel()
    await task.value
    catalog.refresh()
    precondition(!catalog.runOne())
    model.key = "py"
    let restarted = Task { await model.run() }
    try await expect(["Python"])
    restarted.cancel()
    await restarted.value
    print("Swift reactive search passed")
}

@MainActor
func checkLoading() async throws {
    let store = SearchStore(idleLimit: 1)
    store.setPaused(paused: true)
    let driver = store.makeDriver()
    let model = searchModel(store, driver: driver, prefix: "ru", delay: .milliseconds(30))
    let task = Task { await model.run() }
    let end = ContinuousClock.now + .seconds(5)
    while !model.showLoading {
        precondition(ContinuousClock.now < end)
        try await Task.sleep(for: .milliseconds(2))
    }
    store.setPaused(paused: false)
    driver.wake()
    while model.value?.items == nil {
        precondition(ContinuousClock.now < end)
        try await Task.sleep(for: .milliseconds(2))
    }
    precondition(!model.showLoading)
    task.cancel()
    await task.value
    print("Swift indicator passed")
}
