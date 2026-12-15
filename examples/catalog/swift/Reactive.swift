#if canImport(SwiftUI)
import Observation
#endif

struct ViewState: Sendable {
    let revision: UInt64?
    let items: [String]?
    let phase: SearchPhase
    let previous: Bool
}

extension Catalog {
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
            switch next.results {
            case .missing: items = nil
            case .unchanged: items = old?.items
            case .updated(let rows): items = rows
            }
            return ViewState(revision: next.revision, items: items,
                             phase: next.phase, previous: next.previous)
        }, release: { self.unsubscribe() })
    }
}

#if canImport(SwiftUI)
@Observable
#endif
@MainActor
final class SearchModel {
    private let driver: QueryDriver
    private let catalog: Catalog
    private var search: Search?
    private(set) var state: ViewState?
    var prefix: String {
        didSet {
            search?.setPrefix(prefix: prefix)
            driver.wake()
        }
    }

    init(catalog: Catalog, driver: QueryDriver, prefix: String) {
        self.driver = driver
        self.prefix = prefix
        self.catalog = catalog
    }

    // A SwiftUI .task can restart when the view reappears.
    func run() async {
        let handle = catalog.observe(prefix: prefix, debounceMs: 30, keepPrevious: true)
        search = handle
        let subscription = handle.subscribe(on: driver)
        defer {
            subscription.cancel()
            if search === handle { search = nil }
        }
        for await value in subscription.values {
            if Task.isCancelled || search !== handle { break }
            state = value
        }
    }
}

@MainActor
func checkReactive() async throws {
    let catalog = Catalog()
    let model = SearchModel(catalog: catalog, driver: catalog.makeDriver(), prefix: "ru")
    let task = Task { await model.run() }
    func expect(_ items: [String]) async throws {
        let end = ContinuousClock.now + .seconds(5)
        while model.state?.items != items || model.state?.previous == true {
            precondition(ContinuousClock.now < end, "Timed out waiting for search")
            try await Task.sleep(for: .milliseconds(5))
        }
    }
    try await expect(["Ruby", "Rust"])
    model.prefix = "rus"
    model.prefix = "rust"
    try await expect(["Rust"])
    model.prefix = "ru"
    try await expect(["Ruby", "Rust"])
    task.cancel()
    await task.value
    catalog.refresh()
    precondition(!catalog.runOne())
    model.prefix = "py"
    let restarted = Task { await model.run() }
    try await expect(["Python"])
    restarted.cancel()
    await restarted.value
    print("Swift reactive search passed")
}
