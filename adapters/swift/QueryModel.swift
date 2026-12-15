#if canImport(SwiftUI) || FERRO_OBSERVATION
import Observation
#endif

/// The binding for a single active view. Supply only the operations it needs.
@MainActor
public struct QuerySession<Key, Value: Sendable> {
    public let subscription: Subscription<Value>
    public let setKey: (Key) -> Void
    public let visible: (UInt64, Range<Int>) -> Void

    public init(subscription: Subscription<Value>,
                setKey: @escaping (Key) -> Void,
                visible: @escaping (UInt64, Range<Int>) -> Void = { _, _ in }) {
        self.subscription = subscription
        self.setKey = setKey
        self.visible = visible
    }
}

/// Own one model per view. Keep the store and driver shared across views.
#if canImport(SwiftUI) || FERRO_OBSERVATION
@Observable
#endif
@MainActor
public final class QueryModel<Key: Equatable, Value: Sendable> {
    public private(set) var value: Value?
    public private(set) var showLoading = false
    public var key: Key {
        didSet {
            if oldValue != key { session?.setKey(key) }
        }
    }
    private let open: (Key) -> QuerySession<Key, Value>
    private let loading: (Value) -> Bool
    private let delay: Duration
    private var session: QuerySession<Key, Value>?
    var isRunning: Bool { session != nil }
    private var indicator: Task<Void, Never>?

    public init(key: Key, loadingDelay: Duration = .milliseconds(150),
                loading: @escaping (Value) -> Bool,
                open: @escaping (Key) -> QuerySession<Key, Value>) {
        self.key = key
        self.open = open
        self.loading = loading
        self.delay = loadingDelay
    }

    private func setLoading(_ active: Bool) {
        if !active {
            indicator?.cancel()
            indicator = nil
            if showLoading { showLoading = false }
        } else if indicator == nil {
            indicator = Task { [weak self, delay] in
                do { try await Task.sleep(for: delay) } catch { return }
                if !Task.isCancelled { self?.showLoading = true }
            }
        }
    }

    public func visible(revision: UInt64, range: Range<Int>) {
        guard range.lowerBound >= 0, !range.isEmpty, range.upperBound <= Int(UInt32.max) else { return }
        session?.visible(revision, range)
    }

    /// Use from a structured view task. Cancellation releases the Rust handle.
    public func run() async {
        await consume { [weak self] value in self?.value = value }
    }

    func consume(_ receive: (Value) -> Void) async {
        session?.subscription.cancel()
        setLoading(false)
        value = nil
        let current = open(key)
        session = current
        defer {
            current.subscription.cancel()
            if session?.subscription === current.subscription {
                session = nil
                setLoading(false)
            }
        }
        for await next in current.subscription.values {
            guard !Task.isCancelled, session?.subscription === current.subscription else { break }
            receive(next)
            setLoading(loading(next))
        }
    }
}

public struct PageSlice<Row: Sendable, Failure: Sendable>: Sendable {
    public let revision: UInt64?
    public let items: [Row]
    public let loading: Bool
    public let error: Failure?
    public let anchorIndex: Int?
    public let hasBefore: Bool
    public let hasAfter: Bool

    public init(revision: UInt64?, items: [Row], loading: Bool, error: Failure?,
                anchorIndex: Int?, hasBefore: Bool, hasAfter: Bool) {
        self.revision = revision
        self.items = items
        self.loading = loading
        self.error = error
        self.anchorIndex = anchorIndex
        self.hasBefore = hasBefore
        self.hasAfter = hasAfter
    }
}
