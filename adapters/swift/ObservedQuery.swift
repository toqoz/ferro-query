#if canImport(SwiftUI) || FERRO_OBSERVATION
import Observation
#endif

/// One complete value before stream coalescing. Transport deltas never reach the UI.
public struct QueryFrame<Data: Sendable, Failure: Sendable>: Sendable {
    public let revision: UInt64?
    public let data: Data?
    public let error: Failure?
    public let isFetching: Bool
    public let isPreviousData: Bool
    public let window: QueryWindow?

    public init(revision: UInt64?, data: Data?, error: Failure?, isFetching: Bool,
                isPreviousData: Bool, window: QueryWindow? = nil) {
        self.revision = revision
        self.data = data
        self.error = error
        self.isFetching = isFetching
        self.isPreviousData = isPreviousData
        self.window = window
    }
}

public struct QueryWindow: Sendable, Equatable {
    public let anchorIndex: Int?
    public let hasBefore: Bool
    public let hasAfter: Bool

    public init(anchorIndex: Int?, hasBefore: Bool, hasAfter: Bool) {
        self.anchorIndex = anchorIndex
        self.hasBefore = hasBefore
        self.hasAfter = hasAfter
    }
}

/// Generated factories return one of these per view. Creating it opens no Rust
/// observer. Each run owns a single subscription for the lifetime of the task.
#if canImport(SwiftUI) || FERRO_OBSERVATION
@Observable
#endif
@MainActor
public final class ObservedQuery<Key: Equatable, Data: Sendable, Failure: Sendable> {
    public typealias Frame = QueryFrame<Data, Failure>
    public private(set) var data: Data?
    public private(set) var error: Failure?
    public private(set) var isFetching = false
    public private(set) var isPlaceholderData = false
    public private(set) var isPreviousData = false
    public private(set) var revision: UInt64?
    public private(set) var window: QueryWindow?
    public var showLoading: Bool { model.showLoading }
    public var key: Key {
        get { model.key }
        set {
            guard newValue != model.key else { return }
            if isPlaceholderData { data = nil; isPlaceholderData = false }
            if !model.isRunning {
                apply(Frame(revision: nil, data: nil, error: nil, isFetching: false, isPreviousData: false))
            }
            model.key = newValue
        }
    }

    private let model: QueryModel<Key, Frame>
    public init(key: Key, placeholder: Data? = nil, loadingDelay: Duration = .milliseconds(150),
                open: @escaping (Key) -> QuerySession<Key, Frame>) {
        data = placeholder
        isPlaceholderData = placeholder != nil
        model = QueryModel(key: key, loadingDelay: loadingDelay, loading: { $0.isFetching }, open: open)
    }

    // Compare with the last applied revision, not the previous producer frame.
    // The stream can skip the only frame that crossed the FFI with new data.
    func apply(_ frame: Frame) {
        if revision != frame.revision || (isPlaceholderData && frame.error != nil) {
            if isPlaceholderData { isPlaceholderData = false }
            revision = frame.revision
            data = frame.data
        }
        if window != frame.window { window = frame.window }
        if isFetching != frame.isFetching { isFetching = frame.isFetching }
        if isPreviousData != frame.isPreviousData { isPreviousData = frame.isPreviousData }
        if error != nil || frame.error != nil { error = frame.error }
    }

    public func run() async {
        await model.consume { [weak self] frame in self?.apply(frame) }
        if !model.isRunning && isFetching { isFetching = false }
    }

    public func visible(revision: UInt64, range: Range<Int>) {
        model.visible(revision: revision, range: range)
    }
}
