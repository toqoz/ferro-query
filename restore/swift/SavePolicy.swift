// The clock is an input. No tasks, file handles, observable state or callbacks
// participate in deciding which revision to write and when.
struct SavePolicy: Equatable, Sendable {
    typealias Instant = ContinuousClock.Instant

    enum Event {
        case fieldChanged, navigationChanged, invalidNavigation
        case timer, flush, completed(Outcome), close
    }

    enum Outcome { case saved, ioFailure, encodingFailure }
    enum Report: Equatable { case unchanged, pending, saved, failed }

    struct Write: Equatable, Sendable {
        enum Kind: Equatable, Sendable { case automatic, flush, sharedRetry }
        let revision: UInt64
        var retries: Int
        var kind: Kind
    }

    private struct Batch: Equatable, Sendable {
        let first: Instant
        let due: Instant
    }

    private enum Phase: Equatable, Sendable {
        case saved
        case waiting(Batch)
        case backoff(until: Instant, retries: Int)
        case writing(Write, next: Batch?)
        case failed
        case closed
    }

    private let debounce: Duration
    private let maximumDelay: Duration
    private let retryDelays: [Duration]
    private(set) var revision: UInt64 = 0
    private var phase = Phase.saved

    init(debounce: Duration, maximumDelay: Duration, retryDelays: [Duration]) {
        self.debounce = max(.zero, debounce)
        self.maximumDelay = max(.zero, maximumDelay)
        self.retryDelays = retryDelays
    }

    var deadline: Instant? {
        switch phase {
        case .waiting(let batch): batch.due
        case .backoff(let until, _): until
        default: nil
        }
    }

    var write: Write? {
        if case .writing(let write, _) = phase { return write }
        return nil
    }

    func transition(_ event: Event, at now: Instant) -> (state: Self, report: Report) {
        if case .closed = phase { return (self, .unchanged) }
        var next = self
        let report: Report
        switch event {
        case .fieldChanged, .navigationChanged:
            next.revision += 1
            func edited(_ batch: Batch?) -> Batch {
                if let batch, batch.due <= now { return batch }
                let first = batch?.first ?? now
                if case .navigationChanged = event { return Batch(first: first, due: now) }
                return Batch(first: first, due: min(now + debounce, first + maximumDelay))
            }
            switch phase {
            case .writing(let write, let batch):
                next.phase = .writing(write, next: edited(batch))
            case .backoff:
                // New edits change the next snapshot but cannot bypass I/O backoff.
                break
            case .waiting(let batch): next.phase = .waiting(edited(batch))
            default: next.phase = .waiting(edited(nil))
            }
            report = .pending
        case .invalidNavigation:
            next.revision += 1
            if var write {
                // A subsequent valid edit starts a fresh retry budget even if
                // this attempt hasn't returned from the archive yet.
                write.retries = 0
                next.phase = .writing(write, next: nil)
            } else {
                next.phase = .failed
            }
            report = .failed
        case .flush:
            switch phase {
            case .saved: return (self, .unchanged)
            case .writing(var write, let batch):
                // All joiners share the same retry. Joining that retry cannot
                // turn it back into a first attempt.
                if write.kind == .automatic { write.kind = .flush }
                next.phase = .writing(write, next: batch)
            default:
                next.start(.flush)
            }
            report = .unchanged
        case .timer:
            report = .unchanged
        case .completed(let outcome):
            guard case .writing(let attempt, let batch) = phase else { return (self, .unchanged) }
            report = next.finish(attempt, batch: batch, outcome: outcome, at: now)
        case .close:
            next.phase = .closed
            report = .unchanged
        }

        if let deadline = next.deadline, deadline <= now {
            if case .backoff(_, let retries) = next.phase {
                next.start(.automatic, retries: retries)
            } else {
                next.start(.automatic)
            }
        }
        return (next, report)
    }

    private mutating func start(_ kind: Write.Kind, retries: Int = 0) {
        phase = .writing(Write(revision: revision, retries: retries, kind: kind), next: nil)
    }

    private mutating func finish(_ attempt: Write, batch: Batch?, outcome: Outcome,
                                 at now: Instant) -> Report {
        let current = revision == attempt.revision
        if case .ioFailure = outcome, attempt.kind == .flush {
            start(.sharedRetry, retries: attempt.retries)
            return current ? .failed : .unchanged
        }
        if !current, batch == nil {
            // A newer navigation could not be encoded. Keep its diagnostic.
            phase = .failed
            return .unchanged
        }
        switch outcome {
        case .saved:
            phase = batch.map(Phase.waiting) ?? .saved
            return current ? .saved : .unchanged
        case .encodingFailure:
            phase = batch.map(Phase.waiting) ?? .failed
        case .ioFailure:
            if attempt.retries < retryDelays.count {
                phase = .backoff(until: now + retryDelays[attempt.retries], retries: attempt.retries + 1)
            } else {
                phase = .failed
                return .failed
            }
        }
        return current ? .failed : .unchanged
    }
}
