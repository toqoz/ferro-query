import Dispatch

/// One serial worker per store. All mutable driver state is confined to queue.
/// The event source coalesces wakeups, including those sent while a read runs.
public final class QueryDriver: @unchecked Sendable {
    private let queue = DispatchQueue(label: "ferro.query", qos: .userInitiated)
    private let signal: DispatchSourceUserDataAdd
    private let timer: DispatchSourceTimer
    private let runOne: @Sendable () -> Bool
    private let deadline: @Sendable () -> UInt64?
    private let changed: @Sendable () -> [UInt64]
    private var readers: [UInt64: () -> Void] = [:]

    public init(
        runOne: @escaping @Sendable () -> Bool,
        wakeAfterMs: @escaping @Sendable () -> UInt64?,
        takeChanged: @escaping @Sendable () -> [UInt64]
    ) {
        self.runOne = runOne
        deadline = wakeAfterMs
        changed = takeChanged
        signal = DispatchSource.makeUserDataAddSource(queue: queue)
        timer = DispatchSource.makeTimerSource(queue: queue)
        signal.setEventHandler { [weak self] in self?.step() }
        timer.setEventHandler { [weak self] in self?.step() }
        timer.activate()
        signal.activate()
    }

    deinit {
        signal.cancel()
        timer.cancel()
    }

    public func wake() { signal.add(data: 1) }

    private func step() {
        for id in changed() { readers[id]?() }
        if runOne() {
            wake()
        } else if let ms = deadline() {
            timer.schedule(deadline: .now() + .milliseconds(Int(clamping: ms)))
        } else {
            timer.schedule(deadline: .distantFuture)
        }
    }

    /// Merge transport deltas into complete values before buffering. A slow
    /// consumer can then skip intermediate emissions without losing data.
    public func observe<Value: Sendable>(
        token: UInt64,
        read: @escaping @Sendable (Value?) -> Value?,
        release: @escaping @Sendable () -> Void
    ) -> Subscription<Value> {
        let (stream, output) = AsyncStream<Value>.makeStream(bufferingPolicy: .bufferingNewest(1))
        queue.async { [self] in
            precondition(readers[token] == nil, "Observer already registered")
            var last: Value?
            readers[token] = {
                guard let value = read(last) else {
                    output.finish()
                    return
                }
                last = value
                output.yield(value)
            }
            // A concurrent drain may have consumed the initial notification.
            readers[token]?()
            wake()
        }
        output.onTermination = { [weak self] _ in
            release()
            self?.detach(token)
        }
        return Subscription(values: stream, finish: { [self] in
            output.finish()
            wake()
        })
    }

    private func detach(_ token: UInt64) {
        queue.async { [self] in
            readers.removeValue(forKey: token)
            wake()
        }
    }
}

/// Keep this handle alive for the lifetime of one consumer.
public final class Subscription<Value: Sendable>: Sendable {
    public let values: AsyncStream<Value>
    private let finish: @Sendable () -> Void

    fileprivate init(values: AsyncStream<Value>, finish: @escaping @Sendable () -> Void) {
        self.values = values
        self.finish = finish
    }

    public func cancel() { finish() }
    deinit { finish() }
}
