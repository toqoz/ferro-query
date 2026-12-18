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

    @Test(arguments: [Session.CloseDisposition.save, .discard], [false, true])
    func ownerChangeHonorsDisposition(disposition: Session.CloseDisposition,
                                      duringOpen: Bool) async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let host = HostController<VisitID?>()
        let visit = VisitID()
        let a = file
        let b = directory.appendingPathComponent("B.json")
        let original = try await Session.open(at: a, initial: visit)
        await original.close()
        try #require(FileManager.default.fileExists(atPath: a.path))

        var switching: Task<Void, Never>?
        func switchToB() {
            switching = host.transition(owner: "B", disposition: disposition) {
                try await Session.open(at: b, initial: nil)
            }
        }
        await host.transition(owner: "A", disposition: .save) {
            let session = try await Session.open(at: a, initial: nil)
            // Switch after acquiring the lease but before publishing the session.
            if duringOpen { switchToB() }
            return session
        }.value
        if !duringOpen { switchToB() }
        let change = try #require(switching)
        await change.value
        #expect(host.owner == "B")
        let active = try #require(host.session)
        await active.close(.discard)

        let reopened = try await Session.open(at: a, initial: nil)
        #expect(reopened.recovery == nil)
        #expect(reopened.navigation == (disposition == .discard ? nil : visit))
        await reopened.close(.discard)
    }

    @Test func onlyTheImmediateSuccessorDecidesHowToCloseAnOpeningSession() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let host = HostController<VisitID?>()
        let a = file
        let c = directory.appendingPathComponent("C.json")
        let original = try await Session.open(at: a, initial: VisitID())
        await original.close()
        try #require(FileManager.default.fileExists(atPath: a.path))

        var last: Task<Void, Never>?
        await host.transition(owner: "A", disposition: .save) {
            let session = try await Session.open(at: a, initial: nil)
            _ = host.transition(owner: "B", disposition: .discard) {
                Issue.record("B was superseded before it could open")
                throw CancellationError()
            }
            last = host.transition(owner: "C", disposition: .save) {
                #expect(!FileManager.default.fileExists(atPath: a.path))
                return try await Session.open(at: c, initial: nil)
            }
            return session
        }.value
        let change = try #require(last)
        await change.value
        #expect(host.owner == "C")
        let active = try #require(host.session)
        #expect(active.recovery == nil)
        await active.close(.discard)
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
        // Nothing is left to protect, so the lock goes too.
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: expired).path + ".lock"))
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

    @Test func closedScenesDiscardTheirWindowsOnly() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let closed = UUID(), live = UUID(), unbound = UUID(), busy = UUID(), future = UUID()
        let visit = VisitID()
        for (window, scene) in [(closed, "gone"), (live, "kept"), (unbound, nil), (future, "gone too")] {
            let session = try await Session.open(at: storage.file(for: window), initial: visit, managed: true)
            session.scope(for: visit)["body", default: ""] = "draft"
            if let scene { try ManagedStorage.bind(storage.file(for: window), toScene: scene) }
            await session.close()
        }
        // A discarded scene can never restore its window, even in a newer format.
        try Data(#"{"version":99}"#.utf8).write(to: storage.file(for: future))
        try Data("old".utf8).write(to: URL(fileURLWithPath: storage.file(for: closed).path + ".corrupt-1"))
        let held = try await Session.open(at: storage.file(for: busy), initial: visit, managed: true)
        held.scope(for: visit)["body", default: ""] = "draft"
        await held.flush()
        try ManagedStorage.bind(storage.file(for: busy), toScene: "closing")

        #expect(try storage.discardClosedScenes(open: { ["kept"] }) == [busy])
        for window in [closed, future] {
            let path = storage.file(for: window).path
            #expect(!FileManager.default.fileExists(atPath: path))
            #expect(!FileManager.default.fileExists(atPath: path + ".opened"))
            #expect(!FileManager.default.fileExists(atPath: path + ".scene"))
            #expect(!FileManager.default.fileExists(atPath: path + ".lock"))
        }
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: closed).path + ".corrupt-1"))
        for window in [live, unbound, busy] {
            #expect(FileManager.default.fileExists(atPath: storage.file(for: window).path))
        }
        let restored = try await Session.open(at: storage.file(for: live), initial: nil, managed: true)
        #expect(restored.navigation == visit)
        #expect(restored.scope(for: visit)["body", default: ""] == "draft")
        await restored.close()
        await held.close(.discard)
    }

    @Test func discardingClosedScenesRechecksTheBindingAfterLeasing() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let window = UUID(), visit = VisitID()
        let target = storage.file(for: window)
        let session = try await Session.open(at: target, initial: visit, managed: true)
        try ManagedStorage.bind(target, toScene: "old")
        await session.close()

        // An opener rebinds the window to a live scene before the lease.
        let skipped = try storage.discardClosedScenes(open: { ["live"] }) { file in
            do {
                let opener = try FileLease.acquire(file)
                defer { opener.release() }
                try ManagedStorage.bind(file, toScene: "live")
            }
            return try FileLease.acquire(file)
        }
        #expect(skipped.isEmpty)
        let restored = try await Session.open(at: target, initial: nil, managed: true)
        #expect(restored.navigation == visit)
        await restored.close(.discard)
    }

    @Test func aSceneCreatedAfterTheBindingsWereReadIsNeverDiscarded() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let closed = UUID(), created = UUID(), rebound = UUID(), visit = VisitID()
        for (window, scene) in [(closed, "closed"), (rebound, "closed too")] {
            let session = try await Session.open(at: storage.file(for: window), initial: visit, managed: true)
            try ManagedStorage.bind(storage.file(for: window), toScene: scene)
            await session.close()
        }
        let bindings = try storage.sceneBindings()
        // After the bindings are read and before the open sessions are, a new
        // scene saves a window and another reopens a window about to be
        // discarded. An open set that lacks both new scenes must not remove them.
        for (window, scene) in [(created, "new"), (rebound, "newer")] {
            let session = try await Session.open(at: storage.file(for: window), initial: visit, managed: true)
            session.scope(for: visit)["body", default: ""] = scene
            await session.flush()
            try ManagedStorage.bind(storage.file(for: window), toScene: scene)
            await session.close()
        }
        let skipped = try storage.discardClosedScenes(bindings, open: [])
        #expect(skipped.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: closed).path))
        for (window, scene) in [(created, "new"), (rebound, "newer")] {
            let restored = try await Session.open(at: storage.file(for: window), initial: nil, managed: true)
            #expect(restored.scope(for: visit)["body", default: ""] == scene)
            await restored.close()
        }
    }

    @Test func ownerDeletionRemovesABackupQuarantinedAfterTheListing() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let window = UUID()
        let target = storage.file(for: window)
        let session = try await Session.open(at: target, initial: VisitID(), managed: true)
        await session.close()
        let backup = target.path + ".corrupt-late"
        let skipped = try storage.removeSavedState { file in
            // Another session quarantines a checkpoint and closes.
            #expect(FileManager.default.createFile(atPath: backup, contents: Data("bad".utf8)))
            return try FileLease.acquire(file)
        }
        #expect(skipped.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: backup))
        #expect(try FileManager.default.contentsOfDirectory(atPath: directory.path).isEmpty)
    }

    @Test func expiryAndOwnerDeletionRemoveSceneBindings() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let expired = UUID(), recent = UUID()
        for window in [expired, recent] {
            let session = try await Session.open(at: storage.file(for: window), initial: VisitID(), managed: true)
            try ManagedStorage.bind(storage.file(for: window), toScene: window.uuidString)
            await session.close()
        }
        let now = Date()
        try ManagedStorage.markOpened(storage.file(for: expired), at: now.addingTimeInterval(-ManagedStorage.retention - 1))
        #expect(try storage.prune(now: now).isEmpty)
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: expired).path + ".scene"))
        #expect(FileManager.default.fileExists(atPath: storage.file(for: recent).path + ".scene"))
        #expect(try storage.removeSavedState().isEmpty)
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: recent).path + ".scene"))
    }

    @Test func closedWindowsLeaveNoFilesSoCleanupDoesNotGrowWithHistory() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let visit = VisitID()
        let live = UUID()
        let held = try await Session.open(at: storage.file(for: live), initial: visit, managed: true)
        try ManagedStorage.bind(storage.file(for: live), toScene: "live")
        for index in 0..<40 {
            let window = UUID()
            let session = try await Session.open(at: storage.file(for: window), initial: visit, managed: true)
            session.scope(for: visit)["body", default: ""] = "draft \(index)"
            try ManagedStorage.bind(storage.file(for: window), toScene: "closed \(index)")
            await session.close()
            try storage.discardClosedScenes(open: { ["live"] })
        }
        let remaining = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        #expect(Set(remaining.map { String($0.prefix(36)) }) == [live.uuidString])

        // Later launches lease nothing and read only the live window's files.
        var attempted = [URL]()
        let lease: (URL) throws -> FileLease = { attempted.append($0); return try FileLease.acquire($0) }
        #expect(try storage.discardClosedScenes(open: { ["live"] }, acquireLease: lease).isEmpty)
        #expect(try storage.prune(acquireLease: lease).isEmpty)
        #expect(attempted.isEmpty)
        await held.close(.discard)
    }

    @Test func pruningRemovesLocksLeftByEarlierVersionsOnly() async throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let storage = ManagedStorage(directory: directory)
        let orphan = UUID(), live = UUID(), unopened = UUID()
        // Earlier versions kept the lock after deleting a window.
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        #expect(FileManager.default.createFile(atPath: storage.file(for: orphan).path + ".lock", contents: nil))
        #expect(FileManager.default.createFile(atPath: storage.file(for: orphan).path + ".corrupt-1", contents: nil))
        let held = try await Session.open(at: storage.file(for: live), initial: VisitID(), managed: true)
        // A checkpoint without a marker is still restorable.
        let session = try await Session.open(at: storage.file(for: unopened), initial: VisitID(), managed: false)
        session.scope(for: VisitID())["body", default: ""] = "x"
        await session.close()

        #expect(try storage.prune().isEmpty)
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: orphan).path + ".lock"))
        #expect(!FileManager.default.fileExists(atPath: storage.file(for: orphan).path + ".corrupt-1"))
        #expect(FileManager.default.fileExists(atPath: storage.file(for: live).path + ".lock"))
        #expect(FileManager.default.fileExists(atPath: storage.file(for: unopened).path + ".lock"))
        await held.close(.discard)
    }

    @Test func aRemovedLockCanBeAcquiredAgain() throws {
        defer { try? FileManager.default.removeItem(at: directory) }
        let first = try FileLease.acquire(file)
        #expect(throws: FileLease.InUse.self) { try FileLease.acquire(file) }
        first.releaseRemovingLock()
        #expect(!FileManager.default.fileExists(atPath: file.path + ".lock"))
        let second = try FileLease.acquire(file)
        #expect(FileManager.default.fileExists(atPath: file.path + ".lock"))
        #expect(throws: FileLease.InUse.self) { try FileLease.acquire(file) }
        second.release()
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
