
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
    private let defaultDebounce: UInt32
    private let defaultKeep: Bool
    private let defaultDelay: Duration

    public init(_ store: @NAME@Store, parallelism: Int = 2) {
        self.store = store
        defaultDebounce = store.defaultDebounceMs()
        defaultKeep = store.defaultKeepPrevious()
        defaultDelay = .milliseconds(store.defaultLoadingDelayMs())
        driver = QueryDriver(parallelism: parallelism, runOne: { store.runOne() }, wakeAfterMs: { store.wakeAfterMs() },
                             takeChanged: { store.takeChanged() })
        store.setWaker(callback: @NAME@DriverWake(driver))
    }

    public func discard() { store.discard(); driver.wake() }
    public func refresh() { store.refresh(); driver.wake() }
    public func wake() { driver.wake() }
    public func setPaused(_ paused: Bool) { store.setPaused(paused: paused); driver.wake() }

    public func observed(_ key: @KEY@, anchor: @ANCHOR@ = nil,
                         debounceMs: UInt32? = nil, keepPrevious: Bool? = nil,
                         placeholder: [@VALUE@]? = nil, loadingDelay: Duration? = nil) -> @NAME@Model {
        let debounceMs = debounceMs ?? defaultDebounce
        let keepPrevious = keepPrevious ?? defaultKeep
        let loadingDelay = loadingDelay ?? defaultDelay
        let initialKey = key
        return @NAME@Model(key: key, placeholder: placeholder, loadingDelay: loadingDelay) { [store, driver] key in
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
                                  isPreviousData: next.previous, readerPanicked: next.readerPanicked, window: window)
            }, release: { handle.unsubscribe() })
            return QuerySession(subscription: subscription, setKey: { filter in
                handle.switchFilter(filter: filter, keepPrevious: keepPrevious, debounceMs: debounceMs)
                driver.wake()
            }, visible: driver.viewport { revision, range in
                handle.visible(revision: revision, start: UInt32(range.lowerBound), end: UInt32(range.upperBound))
            })
        }
    }
}
