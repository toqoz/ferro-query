
private final class @NAME@DriverWake: @NAME@Wake, @unchecked Sendable {
    private weak var driver: QueryDriver?
    init(_ driver: QueryDriver) { self.driver = driver }
    func wake() { driver?.wake() }
}

public typealias @NAME@Model = ObservedQuery<@KEY@, @VALUE@, @ERROR@>

/// Share one source per store. Each observed model has independent display state.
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
        store.setWaker(⟨callback: ⟩@NAME@DriverWake(driver))
    }

    public func discard() { store.discard(); driver.wake() }
    public func refresh() { store.refresh(); driver.wake() }
    public func wake() { driver.wake() }
    public func setPaused(_ paused: Bool) { store.setPaused(⟨paused: ⟩paused); driver.wake() }
    public func prefetch(_ key: @KEY@) { if store.prefetch(⟨key: ⟩key) { driver.wake() } }
    public func invalidate(_ key: @KEY@) { store.invalidate(⟨key: ⟩key); driver.wake() }

    public func observed(_ key: @KEY@, debounceMs: UInt32? = nil, keepPrevious: Bool? = nil,
                         placeholder: @PLACEHOLDER@ = nil, loadingDelay: Duration? = nil) -> @NAME@Model {
        let debounceMs = debounceMs ?? defaultDebounce
        let keepPrevious = keepPrevious ?? defaultKeep
        let loadingDelay = loadingDelay ?? defaultDelay
        return @NAME@Model(key: key, placeholder: placeholder, loadingDelay: loadingDelay) { [store, driver] key in
            let handle = store.observe(⟨key: ⟩key, ⟨debounceMs: ⟩debounceMs, ⟨keepPrevious: ⟩keepPrevious)
            let subscription: Subscription<@NAME@Model.Frame> = driver.observe(token: handle.token(), read: { old in
                guard let next = handle.snapshot(⟨applied: ⟩old?.revision) else { return nil }
                let data: Optional<@VALUE@>
                switch next.payload {
                case .missing: data = nil
                case .unchanged: data = old?.data
                case .updated(let value): data = .some(value)
                }
                return QueryFrame(revision: next.revision, data: data, error: next.error,
                                  isFetching: next.phase == .queued || next.phase == .fetching,
                                  isPreviousData: next.previous, readerPanicked: next.readerPanicked)
            }, release: { handle.unsubscribe() })
            return QuerySession(subscription: subscription, setKey: { next in
                handle.setKey(⟨key: ⟩next)
                driver.wake()
            })
        }
    }
}
