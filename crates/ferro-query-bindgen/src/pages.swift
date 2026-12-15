
private final class @NAME@DriverWake: @NAME@Wake, @unchecked Sendable {
    private weak var driver: QueryDriver?
    init(_ driver: QueryDriver) { self.driver = driver }
    func wake() { driver?.wake() }
}

public typealias @NAME@Model = ObservedQuery<@KEY@, [@VALUE@], @ERROR@>

@MainActor
public final class @NAME@Queries {
    private let store: @NAME@Store
    private let driver: QueryDriver

    public init(_ store: @NAME@Store, parallelism: Int = 2) {
        self.store = store
        driver = QueryDriver(parallelism: parallelism, runOne: { store.runOne() }, wakeAfterMs: { store.wakeAfterMs() },
                             takeChanged: { store.takeChanged() })
        store.setWaker(callback: @NAME@DriverWake(driver))
    }

    public func refresh() { store.refresh(); driver.wake() }
    public func wake() { driver.wake() }
    public func setPaused(_ paused: Bool) { store.setPaused(paused: paused); driver.wake() }

    public func observed(_ key: @KEY@, anchor: @ANCHOR@ = nil, loadingDelay: Duration = .milliseconds(150)) -> @NAME@Model {
        let initialKey = key
        return @NAME@Model(key: key, loadingDelay: loadingDelay) { [store, driver] key in
            let handle = store.observeAt(filter: key, anchor: key == initialKey ? anchor : nil)
            let subscription: Subscription<@NAME@Model.Frame> = driver.observe(token: handle.token(), read: { old in
                guard let next = handle.snapshot(applied: old?.revision) else { return nil }
                let cached = old?.revision == next.revision ? old : nil
                let window = next.updated.map {
                    QueryWindow(anchorIndex: $0.anchorIndex.map(Int.init), hasBefore: $0.hasBefore,
                                hasAfter: $0.hasAfter)
                } ?? cached?.window
                return QueryFrame(revision: next.revision, data: next.updated?.items ?? cached?.data,
                                  error: next.error, isFetching: next.loading,
                                  isPreviousData: next.previous, window: window)
            }, release: { handle.unsubscribe() })
            return QuerySession(subscription: subscription, setKey: { filter in
                handle.setFilter(filter: filter)
                driver.wake()
            }, visible: driver.viewport { revision, range in
                handle.visible(revision: revision, start: UInt32(range.lowerBound), end: UInt32(range.upperBound))
            })
        }
    }
}
