#if canImport(SwiftUI) || WHIT_OBSERVATION
import Observation
#endif

/// One complete value before stream coalescing. Transport deltas never reach the UI.
public struct QueryFrame<Data: Sendable, Failure: Sendable>: Sendable {
    public let revision: UInt64?
    public let data: Data?
    public let error: Failure?
    public let isFetching: Bool
    public let isPreviousData: Bool
    public let readerPanicked: Bool
    public let window: QueryWindow?

    public init(revision: UInt64?, data: Data?, error: Failure?, isFetching: Bool,
                isPreviousData: Bool, readerPanicked: Bool = false, window: QueryWindow? = nil) {
        self.revision = revision
        self.data = data
        self.error = error
        self.isFetching = isFetching
        self.isPreviousData = isPreviousData
        self.readerPanicked = readerPanicked
        self.window = window
    }
}

public struct QueryWindow: Sendable, Equatable {
    public let anchorIndex: Int?
    public let hasBefore: Bool
    public let hasAfter: Bool
    public let anchorExact: Bool
    public let initialPosition: QueryPosition?
    public let session: UInt64?

    public init(anchorIndex: Int?, hasBefore: Bool, hasAfter: Bool, anchorExact: Bool = false,
                initialPosition: QueryPosition? = nil, session: UInt64? = nil) {
        self.anchorIndex = anchorIndex
        self.hasBefore = hasBefore
        self.hasAfter = hasAfter
        self.anchorExact = anchorExact
        self.initialPosition = initialPosition
        self.session = session
    }
}

/// Generated factories return one of these per view. Creating it opens no Rust
/// observer. Each run owns a single subscription for the lifetime of the task.
#if canImport(SwiftUI) || WHIT_OBSERVATION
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
    public private(set) var readerPanicked = false
    public private(set) var startupError: (any Error)?
    public var showLoading: Bool { model?.showLoading ?? false }
    public var key: Key {
        get { model?.key ?? pendingKey }
        set {
            guard newValue != key else { return }
            restore = nil
            pendingKey = newValue
            if isPlaceholderData { data = nil; isPlaceholderData = false }
            if model?.isRunning != true {
                apply(Frame(revision: nil, data: nil, error: nil, isFetching: false, isPreviousData: false))
            }
            model?.key = newValue
        }
    }

    private var model: QueryModel<Key, Frame>?
    private var pendingKey: Key
    private var generation: UInt64 = 0
    private var restore: (@Sendable () async -> Data?)?
    private var connect: (@MainActor (Key) async throws -> ObservedQuery)?

    /// Scope a model to one session. Opening the real source can wait for
    /// authentication or a database while the view already displays rows.
    public init(key: Key, placeholder: Data? = nil,
                restore: (@Sendable () async -> Data?)? = nil,
                connect: @escaping @MainActor (Key) async throws -> ObservedQuery) {
        pendingKey = key
        self.restore = restore
        self.connect = connect
        data = placeholder
        isPlaceholderData = placeholder != nil
    }

    public init(key: Key, placeholder: Data? = nil, loadingDelay: Duration = .milliseconds(150),
                open: @escaping (Key) -> QuerySession<Key, Frame>) {
        data = placeholder
        isPlaceholderData = placeholder != nil
        pendingKey = key
        model = QueryModel(key: key, loadingDelay: loadingDelay, loading: { $0.isFetching }, open: open)
    }

    public init(key: Key, placeholder: Data? = nil, loadingDelay: Duration = .milliseconds(150),
                openWithPosition: @escaping (Key, QueryPosition?) -> QuerySession<Key, Frame>) {
        data = placeholder
        isPlaceholderData = placeholder != nil
        pendingKey = key
        model = QueryModel(key: key, loadingDelay: loadingDelay, loading: { $0.isFetching },
                           openWithPosition: openWithPosition)
    }

    public func positionAt(revision: UInt64, index: Int) -> String? {
        guard !isPlaceholderData, !isPreviousData, !isFetching, self.revision == revision else { return nil }
        return model?.positionAt(revision: revision, index: index)
    }

    // Compare with the last applied revision, not the previous producer frame.
    // The stream can skip the only frame that crossed the FFI with new data.
    func apply(_ frame: Frame) {
        if readerPanicked != frame.readerPanicked { readerPanicked = frame.readerPanicked }
        if revision != frame.revision {
            if isPlaceholderData { isPlaceholderData = false }
            revision = frame.revision
            data = frame.data
        }
        if window != frame.window { window = frame.window }
        if isFetching != frame.isFetching { isFetching = frame.isFetching }
        if isPreviousData != frame.isPreviousData { isPreviousData = frame.isPreviousData }
        if error != nil || frame.error != nil { error = frame.error }
    }

    public func run() async { await run(restoring: nil) }

    public func run(restoring: QueryPosition?) async {
        generation &+= 1
        let token = generation
        let initial = key
        startupError = nil
        let disk = Task { [weak self, restore] in
            guard let value = await restore?(), !Task.isCancelled, let self,
                  generation == token, key == initial, revision == nil else { return }
            data = value
            isPlaceholderData = true
        }
        defer {
            disk.cancel()
            if generation == token { isFetching = false }
        }
        if model == nil, let connect {
            isFetching = true
            do {
                let source = try await connect(initial)
                guard generation == token, !Task.isCancelled else { return }
                guard let ready = source.model else { throw ConnectionError.nestedDeferredSource }
                ready.key = pendingKey
                model = ready
            } catch {
                guard generation == token, !Task.isCancelled else { return }
                startupError = error
                isFetching = false
                await disk.value
                return
            }
        }
        await model?.consume(restoring: restoring) { [weak self] frame in
            guard let self, generation == token else { return }
            if frame.revision != nil { disk.cancel(); restore = nil }
            apply(frame)
        }
    }

    private enum ConnectionError: Error { case nestedDeferredSource }

    public func visible(revision: UInt64, range: Range<Int>) {
        model?.visible(revision: revision, range: range)
    }
}
