
public enum @NAME@ActionError: Error {
    case busy
    case failed(@ERROR@)
}

#if canImport(SwiftUI) || FERRO_OBSERVATION
@Observable
#endif
@MainActor
public final class @NAME@Action {
    private let command: @NAME@Command
    private let rejectsOverlap: Bool
    private var pending = 0
    private var generation: UInt64 = 0
    public var isRunning: Bool { pending > 0 }
    public private(set) var error: @ERROR@?

    public init(_ command: @NAME@Command) {
        self.command = command
        rejectsOverlap = command.rejectsOverlap()
    }

    public func callAsFunction(_ input: @INPUT@) async throws(@NAME@ActionError) -> @OUTPUT@ {
        guard !rejectsOverlap || pending == 0 else { throw .busy }
        pending += 1
        defer { pending -= 1 }
        generation &+= 1
        let ticket = generation
        error = nil
        let outcome: @NAME@Outcome = await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async { [command] in
                continuation.resume(returning: command.runCommand(input: input))
            }
        }
        switch outcome {
        @SUCCESS@
        case .busy: throw .busy
        case .failed(let reason):
            if ticket == generation { error = reason }
            throw .failed(reason)
        }
    }
}
