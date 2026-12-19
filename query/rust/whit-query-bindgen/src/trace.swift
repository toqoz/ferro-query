
public enum WhitTracing {
    @TaskLocal public static var current: WhitTrace?

    public static func event(_ name: String) {
        current?.event(name: name)
    }

    @MainActor
    public static func withSpan<T>(_ name: String, _ work: @MainActor () async throws -> T) async rethrows -> T {
        let span = WhitTrace(operation: name, parent: current)
        return try await $current.withValue(span) { try await work() }
    }
}

#if canImport(OSLog)
import OSLog

public final class WhitSystemLog: WhitLogSink, Sendable {
    private let logger: Logger
    public init(subsystem: String) {
        logger = Logger(subsystem: subsystem, category: "whit")
    }
    public func writeLine(line: String) {
        logger.info("\(line, privacy: .private)")
    }
}
#endif
