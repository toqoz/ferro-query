import Foundation
import Testing
@testable import WhitRestore

private final class EncodeProbe: @unchecked Sendable {
    private let lock = NSLock()
    private var calls = 0
    let shouldFail: Bool
    let gate: DispatchSemaphore?

    init(shouldFail: Bool = false, gate: DispatchSemaphore? = nil) {
        self.shouldFail = shouldFail
        self.gate = gate
    }

    var count: Int { lock.withLock { calls } }

    func record() throws {
        lock.withLock { calls += 1 }
        if let gate, gate.wait(timeout: .now() + 10) != .success {
            throw Failure.blocked
        }
        if shouldFail { throw Failure.encoding }
    }

    enum Failure: Error { case blocked, encoding }
}

// Control actual replacement attempts, not encoding calls (an immediate
// retry deliberately reuses the bytes from the first attempt).
private final class WriteProbe: @unchecked Sendable {
    private let lock = NSLock()
    private var calls = 0
    private let failCount: Int
    let first = DispatchSemaphore(value: 0)
    let second = DispatchSemaphore(value: 0)

    init(failCount: Int) { self.failCount = failCount }

    var count: Int { lock.withLock { calls } }

    func replace(_ bytes: Data, _ file: URL) throws {
        let attempt = lock.withLock {
            calls += 1
            return calls
        }
        let gate = attempt == 1 ? first : attempt == 2 ? second : nil
        if let gate, gate.wait(timeout: .now() + 10) != .success {
            throw CocoaError(.fileWriteUnknown)
        }
        if attempt <= failCount { throw CocoaError(.fileWriteUnknown) }
        try Archive.replaceFile(bytes, file)
    }

    func release() {
        first.signal()
        second.signal()
    }
}

private struct CountedValue: Codable, Sendable {
    let number: Int
    let probe: EncodeProbe?

    init(_ number: Int, probe: EncodeProbe? = nil) {
        self.number = number
        self.probe = probe
    }

    init(from decoder: Decoder) throws {
        number = try decoder.singleValueContainer().decode(Int.self)
        probe = nil
    }

    func encode(to encoder: Encoder) throws {
        try probe?.record()
        var container = encoder.singleValueContainer()
        try container.encode(number)
    }
}

@MainActor
struct CheckpointPolicyTests {
    private typealias Session = Restoration<VisitID?>
    private let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var file: URL { directory.appendingPathComponent("window") }

    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition(), ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        try #require(condition(), "Timed out waiting for checkpoint")
    }

    @Test func continuousEditsReachMaximumDelayWithoutAQuietPeriod() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let session = try await Session.open(at: file, initial: visit,
                                             debounce: .seconds(10), maximumDelay: .milliseconds(120))
        let scope = session.scope(for: visit)
        scope["sequence", default: 0] = 1
        let end = ContinuousClock.now + .seconds(3)
        var sequence = 1
        // Nothing is idle for the ten-second debounce interval.
        while !FileManager.default.fileExists(atPath: file.path), ContinuousClock.now < end {
            try await Task.sleep(for: .milliseconds(15))
            sequence += 1
            scope["sequence", default: 0] = sequence
        }
        let saved = try #require(try await Archive(file: file).load())
        #expect(sequence > 1)
        #expect((saved.fields[visit]?["sequence"]?.read(Int.self) ?? 0) > 0)
        await session.flush()
        let final = try #require(try await Archive(file: file).load())
        #expect(final.fields[visit]?["sequence"]?.read(Int.self) == sequence)
        await session.close(.discard)
    }

    @Test func quietPeriodAndNavigationRequestSaveBeforeMaximumDelay() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let first = VisitID(), second = VisitID()
        let session = try await Session.open(at: file, initial: first,
                                             debounce: .milliseconds(50), maximumDelay: .seconds(60))
        session.scope(for: first)["body", default: ""] = "edit"
        #expect(!FileManager.default.fileExists(atPath: file.path))
        try await waitUntil { session.status == .saved }
        let saved = try #require(try await Archive(file: file).load())
        #expect(saved.fields[first]?["body"]?.read(String.self) == "edit")
        session.navigation = second
        try await waitUntil { session.status == .saved }
        let moved = try #require(try await Archive(file: file).load())
        #expect(moved.fields[first] == nil)
        #expect(moved.fields[second] != nil)
        await session.close(.discard)
    }

    @Test func unchangedFieldsAreEncodedOnceAndEqualCheckpointsAreNotRewritten() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let session = try await Session.open(at: file, initial: visit)
        let scope = session.scope(for: visit)
        let probe = EncodeProbe()
        scope["count", default: CountedValue(0)] = CountedValue(7, probe: probe)
        scope["text", default: ""] = "first"
        scope["map", default: [String: Int]()] = ["a": 1, "b": 2, "c": 3]
        await session.flush()
        #expect(probe.count == 1)

        scope["text", default: ""] = "second"
        await session.flush()
        #expect(probe.count == 1)
        let original = try Data(contentsOf: file)
        let stamp = Date(timeIntervalSince1970: 1000)
        try FileManager.default.setAttributes([.modificationDate: stamp], ofItemAtPath: file.path)

        // A new typed value is encoded once, but equality is based on the
        // bytes, not the edit's identity or the order of dictionary entries.
        scope["count", default: CountedValue(0)] = CountedValue(7, probe: probe)
        scope["map", default: [String: Int]()] = ["c": 3, "b": 2, "a": 1]
        await session.flush()
        #expect(probe.count == 2)
        #expect(try Data(contentsOf: file) == original)
        await session.close()
        #expect(probe.count == 2)
        #expect(try FileManager.default.attributesOfItem(atPath: file.path)[.modificationDate] as? Date == stamp)

        // A v1 checkpoint loaded from disk can also skip an equal write.
        let reopened = try await Session.open(at: file, initial: nil)
        reopened.scope(for: visit)["text", default: ""] = "second"
        await reopened.flush()
        #expect(reopened.status == .saved)
        #expect(try FileManager.default.attributesOfItem(atPath: file.path)[.modificationDate] as? Date == stamp)
        await reopened.close(.discard)
    }

    @Test func delayedWriterAndConcurrentFlushesKeepTheLatestRevision() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let session = try await Session.open(at: file, initial: visit, debounce: .seconds(60))
        let scope = session.scope(for: visit)
        let gate = DispatchSemaphore(value: 0)
        let probe = EncodeProbe(gate: gate)
        scope["count", default: CountedValue(0)] = CountedValue(1, probe: probe)
        let first = Task { await session.flush() }
        defer { gate.signal() }
        try await waitUntil { probe.count == 1 }
        let sameRevision = Task { await session.flush() }
        // Let the second flush join the first write, then edit while it runs.
        await Task.yield()
        for n in 2...100 {
            scope["count", default: CountedValue(0)] = CountedValue(n)
        }
        let newest = Task { await session.flush() }
        gate.signal()
        await first.value
        await sameRevision.value
        await newest.value
        #expect(session.status == .saved)
        #expect(probe.count == 1)
        let saved = try #require(try await Archive(file: file).load())
        #expect(saved.fields[visit]?["count"]?.read(CountedValue.self)?.number == 100)
        await session.close(.discard)
    }

    @Test func concurrentFlushesJoinOneImmediateRetryOfAnAutomaticWrite() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let probe = WriteProbe(failCount: 1)
        let session = try await Session.open(at: file, initial: visit, debounce: .zero,
                                             maximumDelay: .zero, managed: false,
                                             retryDelays: [.seconds(60)], replace: probe.replace)
        defer { probe.release() }
        let scope = session.scope(for: visit)
        scope["body", default: ""] = "first"
        try await waitUntil { probe.count == 1 }

        var entered = 0
        var finished = 0
        func flush() -> Task<Void, Never> {
            Task { @MainActor in
                entered += 1
                await session.flush()
                finished += 1
            }
        }
        let joiners = (0..<8).map { _ in flush() }
        try await waitUntil { entered == 8 }
        scope["body", default: ""] = "latest"
        let newest = flush()
        try await waitUntil { entered == 9 }
        probe.first.signal()

        // The ordinary retry delay is 60 seconds, so the second attempt
        // must be the immediate flush retry, not the background timer.
        try await waitUntil { probe.count == 2 || finished != 0 }
        #expect(probe.count == 2)
        #expect(finished == 0)
        probe.second.signal()
        for joiner in joiners { await joiner.value }
        await newest.value
        #expect(probe.count == 2)
        #expect(session.status == .saved)
        #expect(session.lastError == nil)
        let saved = try #require(try await Archive(file: file).load())
        #expect(saved.fields[visit]?["body"]?.read(String.self) == "latest")
        await session.close(.discard)
    }

    @Test func failedImmediateRetryDoesNotMultiplyAcrossConcurrentFlushes() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let probe = WriteProbe(failCount: .max)
        let session = try await Session.open(at: file, initial: visit, debounce: .seconds(60),
                                             managed: false, retryDelays: [.seconds(60)],
                                             replace: probe.replace)
        defer { probe.release() }
        session.scope(for: visit)["body", default: ""] = "draft"
        let first = Task { await session.flush() }
        try await waitUntil { probe.count == 1 }
        var entered = 0
        var finished = 0
        let joiners = (0..<8).map { _ in
            Task { @MainActor in
                entered += 1
                await session.flush()
                finished += 1
            }
        }
        try await waitUntil { entered == 8 }
        probe.first.signal()
        try await waitUntil { probe.count == 2 || finished != 0 }
        #expect(probe.count == 2)
        #expect(finished == 0)
        // Even a flush that starts during the retry must join it, not
        // grant that retry a new immediate attempt of its own.
        let late = Task { @MainActor in
            entered += 1
            await session.flush()
            finished += 1
        }
        try await waitUntil { entered == 9 }
        probe.second.signal()

        await first.value
        for joiner in joiners { await joiner.value }
        await late.value
        #expect(probe.count == 2)
        #expect(session.status == .failed)
        #expect(session.lastError != nil)
        #expect(!FileManager.default.fileExists(atPath: file.path))
        await session.close(.discard)
    }

    @Test func immediateRetryDoesNotConsumeAutomaticRetryBudget() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let probe = WriteProbe(failCount: .max)
        // Use short equivalents of the three production backoff intervals.
        let session = try await Session.open(at: file, initial: visit, debounce: .seconds(60),
                                             managed: false,
                                             retryDelays: [.milliseconds(20), .milliseconds(40), .milliseconds(80)],
                                             replace: probe.replace)
        defer { probe.release() }
        probe.release()
        session.scope(for: visit)["body", default: ""] = "draft"
        await session.flush()
        // One original attempt, one immediate retry, three automatic retries.
        try await waitUntil { probe.count >= 5 && session.status == .failed }
        try await Task.sleep(for: .milliseconds(150))
        #expect(probe.count == 5)
        #expect(session.lastError != nil)
        await session.close(.discard)
    }

    @Test func discardBeforeFailedWriteCompletesSuppressesImmediateRetry() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let probe = WriteProbe(failCount: 1)
        let session = try await Session.open(at: file, initial: visit, debounce: .seconds(60),
                                             managed: false, retryDelays: [.seconds(60)],
                                             replace: probe.replace)
        defer { probe.release() }
        session.scope(for: visit)["body", default: ""] = "draft"
        let flush = Task { await session.flush() }
        try await waitUntil { probe.count == 1 }
        let close = Task { await session.close(.discard) }
        try await waitUntil { session.lifecycle == .closing }
        probe.first.signal()
        await flush.value
        await close.value
        #expect(probe.count == 1)
        #expect(session.lifecycle == .closed)
        #expect(!FileManager.default.fileExists(atPath: file.path))
    }

    @Test func automaticFailureWithoutFlushKeepsItsBackoff() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let probe = WriteProbe(failCount: 1)
        let session = try await Session.open(at: file, initial: visit, debounce: .zero,
                                             maximumDelay: .zero, managed: false,
                                             retryDelays: [.seconds(60)], replace: probe.replace)
        defer { probe.release() }
        session.scope(for: visit)["body", default: ""] = "draft"
        try await waitUntil { probe.count == 1 }
        probe.first.signal()
        try await waitUntil { session.status == .failed || probe.count > 1 }
        #expect(session.status == .failed)
        #expect(probe.count == 1)
        await session.close(.discard)
    }

    @Test func discardDuringImmediateRetryCannotRecreateCheckpoint() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let probe = WriteProbe(failCount: 1)
        let session = try await Session.open(at: file, initial: visit, debounce: .seconds(60),
                                             managed: false, retryDelays: [.seconds(60)],
                                             replace: probe.replace)
        defer { probe.release() }
        session.scope(for: visit)["body", default: ""] = "draft"
        let flush = Task { await session.flush() }
        try await waitUntil { probe.count == 1 }
        probe.first.signal()
        try await waitUntil { probe.count == 2 }
        let close = Task { await session.close(.discard) }
        try await waitUntil { session.lifecycle == .closing }
        probe.second.signal()
        await flush.value
        await close.value
        #expect(probe.count == 2)
        #expect(session.lifecycle == .closed)
        #expect(!FileManager.default.fileExists(atPath: file.path))
    }

    @Test func writeFailureRetriesLatestSnapshotAndReusesEncodedFields() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let session = try await Session.open(at: file, initial: visit, debounce: .seconds(10),
                                             managed: false, retryDelays: [.milliseconds(250), .milliseconds(500)])
        // The lease remains on its sibling file; a directory at the target
        // path makes atomic file replacement fail on macOS and Linux.
        try FileManager.default.createDirectory(at: file, withIntermediateDirectories: true)
        let scope = session.scope(for: visit)
        let probe = EncodeProbe()
        scope["count", default: CountedValue(0)] = CountedValue(7, probe: probe)
        scope["text", default: ""] = "old"
        await session.flush()
        #expect(session.status == .failed)
        #expect(session.lastError != nil)
        #expect(probe.count == 1)
        try FileManager.default.removeItem(at: file)
        scope["text", default: ""] = "new"
        try await waitUntil { session.status == .saved }
        #expect(session.lastError == nil)
        #expect(probe.count == 1)
        let saved = try #require(try await Archive(file: file).load())
        #expect(saved.fields[visit]?["text"]?.read(String.self) == "new")
        await session.close(.discard)
    }

    @Test func encodingErrorsAreNotRetriedUntilAChange() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let session = try await Session.open(at: file, initial: visit, managed: false,
                                             retryDelays: [.milliseconds(10), .milliseconds(20)])
        let scope = session.scope(for: visit)
        let probe = EncodeProbe(shouldFail: true)
        scope["count", default: CountedValue(0)] = CountedValue(1, probe: probe)
        await session.flush()
        #expect(session.status == .failed)
        try await Task.sleep(for: .milliseconds(100))
        #expect(probe.count == 1)
        #expect(!FileManager.default.fileExists(atPath: file.path))
        scope["count", default: CountedValue(0)] = CountedValue(2)
        await session.flush()
        #expect(session.status == .saved)
        await session.close(.discard)
    }

    @Test func closingCancelsRetryAndNeverRecreatesDiscardedCheckpoint() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let session = try await Session.open(at: file, initial: visit, managed: false,
                                             retryDelays: [.milliseconds(250), .milliseconds(500)])
        try FileManager.default.createDirectory(at: file, withIntermediateDirectories: true)
        session.scope(for: visit)["body", default: ""] = "discard"
        await session.flush()
        #expect(session.status == .failed)
        try FileManager.default.removeItem(at: file)
        await session.close(.discard)
        try await Task.sleep(for: .milliseconds(850))
        #expect(session.lifecycle == .closed)
        #expect(!FileManager.default.fileExists(atPath: file.path))
    }
}
