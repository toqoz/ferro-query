import Foundation
import Testing
@testable import WhitRestore

@MainActor
struct HostTests {
    typealias Session = Restoration<VisitID?>
    private let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var file: URL { directory.appendingPathComponent("window.json") }

    @Test func ownershipAndCloseSave() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let first = try await Session.open(at: file, initial: visit, debounce: .seconds(60))
        let scope = first.scope(for: visit)
        scope["body", default: ""] = "draft"
        let collision = try await Session.open(at: file, initial: nil)
        guard case .inUse = collision.recovery else { Issue.record("Expected a collision"); return }
        #expect(collision.status == .disabled)
        await collision.close(.discard)
        await first.close(.save)
        #expect(first.lifecycle == .closed)
        scope["body", default: ""] = "late"
        first.navigation = nil
        await first.flush()
        let next = try await Session.open(at: file, initial: nil)
        #expect(next.recovery == nil)
        #expect(next.navigation == visit)
        #expect(next.scope(for: visit)["body", default: ""] == "draft")
        await next.close(.discard)
        #expect(!FileManager.default.fileExists(atPath: file.path))
        #expect(FileManager.default.fileExists(atPath: file.path + ".lock"))
    }

    @Test func discardNeverRecreatesFileAndConcurrentCloseWaits() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let visit = VisitID()
        let first = try await Session.open(at: file, initial: visit)
        let scope = first.scope(for: visit)
        scope["body", default: ""] = "saved"
        await first.flush()
        scope["body", default: ""] = "unsaved"
        first.navigation = VisitID() // immediate write may already be queued
        let closing = Task { await first.close(.discard) }
        while first.lifecycle == .open { await Task.yield() }
        await first.close(.save)
        await closing.value
        #expect(first.lifecycle == .closed)
        scope["body", default: ""] = "outgoing"
        await first.flush()
        #expect(!FileManager.default.fileExists(atPath: file.path))
        let opened = try await Session.open(at: file, initial: nil)
        #expect(opened.navigation == nil)
        await opened.close(.discard)
    }

    @Test func quickOwnerSwitchWaitsForTheOldLease() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let host = HostController<VisitID?>()
        let visit = VisitID()
        let a = file
        let b = directory.appendingPathComponent("B.json")
        await host.transition(owner: "A", disposition: .save) {
            try await Session.open(at: a, initial: visit)
        }.value
        let original = try #require(host.session)
        original.scope(for: visit)["body", default: ""] = "A"
        let switching = host.transition(owner: "B", disposition: .save) {
            try await Session.open(at: b, initial: nil)
        }
        let returning = host.transition(owner: "A", disposition: .save) {
            try await Session.open(at: a, initial: nil)
        }
        await switching.value
        await returning.value
        #expect(original.lifecycle == .closed)
        let reopened = try #require(host.session)
        #expect(reopened.recovery == nil)
        #expect(reopened.navigation == visit)
        #expect(reopened.scope(for: visit)["body", default: ""] == "A")
        await reopened.close(.discard)
    }

    @Test func expiryUsesLastOpenAndNeverRemovesOwnedOrUnknownWindows() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let expired = UUID(), busy = UUID(), unknown = UUID(), recent = UUID()
        let now = Date(), old = now.addingTimeInterval(-ManagedStorage.retention - 1)
        let first = try await Session.open(at: storage.file(for: expired), initial: VisitID(), managed: true)
        try ManagedStorage.markOpened(storage.file(for: expired), at: old)
        await first.close() // a recent write does not extend the last open date
        let held = try await Session.open(at: storage.file(for: busy), initial: VisitID(), managed: true)
        try ManagedStorage.markOpened(storage.file(for: busy), at: old)
        try Data(#"{"version":99}"#.utf8).write(to: storage.file(for: unknown))
        try ManagedStorage.markOpened(storage.file(for: unknown), at: old)
        let fresh = try await Session.open(at: storage.file(for: recent), initial: VisitID(), managed: true)
        await fresh.close()
        #expect(try storage.prune(now: now) == [busy])
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: expired).path))
        #expect(FileManager.default.fileExists(atPath: storage.file(for: expired).path + ".lock"))
        #expect(FileManager.default.fileExists(atPath: storage.file(for: unknown).path))
        #expect(FileManager.default.fileExists(atPath: storage.file(for: recent).path))
        #expect(try storage.removeSavedState() == [busy])
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: unknown).path))
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: recent).path))
        await held.close(.discard)
    }

    @Test func pruningDoesNotContendWithRecentWindows() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let now = Date()
        let firstWindow = UUID(), secondWindow = UUID(), expiredWindow = UUID()
        let noMarkerWindow = UUID(), badMarkerWindow = UUID()
        let visit = VisitID()
        let first = try await Session.open(at: storage.file(for: firstWindow), initial: visit, managed: true)
        first.scope(for: visit)["body", default: ""] = "first draft"
        await first.close()
        let checkpoint = try Data(contentsOf: storage.file(for: firstWindow))
        try checkpoint.write(to: storage.file(for: noMarkerWindow))
        try checkpoint.write(to: storage.file(for: badMarkerWindow))
        try Data("bad date".utf8).write(to: storage.file(for: badMarkerWindow).appendingPathExtension("opened"))

        let second = try await Session.open(at: storage.file(for: secondWindow), initial: VisitID(), managed: true)
        let expired = try await Session.open(at: storage.file(for: expiredWindow), initial: VisitID(), managed: true)
        try ManagedStorage.markOpened(storage.file(for: expiredWindow),
                                      at: now.addingTimeInterval(-ManagedStorage.retention - 1))
        await expired.close()

        // Pruning must not even attempt to lease recent windows (including a
        // currently owned one), since that could collide with a concurrent open.
        var attempted = [URL]()
        let skipped = try storage.prune(now: now) { file in
            attempted.append(file)
            return try FileLease.acquire(file)
        }
        #expect(attempted == [storage.file(for: expiredWindow)])
        #expect(skipped.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: expiredWindow).path))
        for window in [noMarkerWindow, badMarkerWindow] {
            #expect(try Data(contentsOf: storage.file(for: window)) == checkpoint)
            #expect(!FileManager.default.fileExists(atPath: storage.file(for: window).path + ".lock"))
        }

        let restored = try await Session.open(at: storage.file(for: firstWindow), initial: nil, managed: true)
        #expect(restored.recovery == nil)
        #expect(restored.navigation == visit)
        #expect(restored.scope(for: visit)["body", default: ""] == "first draft")
        await restored.close()
        // Explicit owner deletion still attempts leases for recent windows.
        #expect(try storage.removeSavedState() == [secondWindow])
        await second.close(.discard)
    }

    @Test func pruningRechecksLastOpenAfterAcquiringLease() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let now = Date(), window = UUID(), visit = VisitID()
        let target = storage.file(for: window)
        let session = try await Session.open(at: target, initial: visit, managed: true)
        session.scope(for: visit)["body", default: ""] = "keep this draft"
        await session.close()
        try ManagedStorage.markOpened(target, at: now.addingTimeInterval(-ManagedStorage.retention - 1))

        // Another opener can renew the marker after candidate selection and
        // release its lease before the pruner acquires it.
        var attempts = 0
        let skipped = try storage.prune(now: now) { file in
            attempts += 1
            do {
                let opener = try FileLease.acquire(file)
                defer { opener.release() }
                try ManagedStorage.markOpened(file, at: now)
            }
            return try FileLease.acquire(file)
        }
        #expect(attempts == 1)
        #expect(skipped.isEmpty)
        let restored = try await Session.open(at: target, initial: nil, managed: true)
        #expect(restored.recovery == nil)
        #expect(restored.navigation == visit)
        #expect(restored.scope(for: visit)["body", default: ""] == "keep this draft")
        await restored.close(.discard)
    }

    #if os(Linux)
    @Test func lockSurvivesAtomicReplacementAndIsVisibleToOtherProcesses() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let owner = try await Session.open(at: file, initial: VisitID())
        await owner.flush()
        func probe() throws -> Int32 {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/flock")
            process.arguments = ["-n", file.path + ".lock", "true"]
            try process.run()
            process.waitUntilExit()
            return process.terminationStatus
        }
        #expect(try probe() == 1)
        owner.navigation = VisitID()
        await owner.flush()
        #expect(try probe() == 1)
        await owner.close()
        #expect(try probe() == 0)
    }
    #endif
}
