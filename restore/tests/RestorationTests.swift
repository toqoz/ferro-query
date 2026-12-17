import Foundation
import Observation
import Testing
@testable import WhitRestore

private struct Visit: Codable, Hashable, Sendable {
    let product: Int
    var id = VisitID()
}

private struct Navigation: Codable, Equatable, Sendable {
    enum Dialog: Codable, Equatable { case edit(Visit) }

    var path: [Visit] = []
    var dialog: Dialog?
    var selection: Visit?
    var browsing = false
}

private typealias Session = Restoration<Navigation>

@MainActor
struct RestorationTests {
    private let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var file: URL { dir.appendingPathComponent("window") }

    @Test func visitsSurviveInHiddenTabsAndNestedPresentations() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let session = try await Session.open(at: file, initial: Navigation())
        let first = Visit(product: 42), second = Visit(product: 42), sheet = Visit(product: 42)
        #expect(first.id != second.id)
        session.navigation.path = [first, second]
        session.navigation.dialog = .edit(sheet)
        session.scope(for: first.id)["name", default: ""] = "first"
        session.scope(for: second.id)["name", default: ""] = "second"
        session.scope(for: sheet.id)["flag", default: false] = true
        session.scope(for: sheet.id)["count", default: 0] = 3
        session.navigation.browsing = true
        let split = Visit(product: 42)
        session.navigation.selection = split
        let field = session.scope(for: split.id)
        for n in 1...100 { field["index", default: 0] = n }
        #expect(session.status == .pending)
        await session.flush()
        #expect(session.status == .saved)

        await session.close()
        let restored = try await Session.open(at: file, initial: Navigation())
        #expect(session.navigation == restored.navigation)
        #expect(restored.scope(for: first.id)["name", default: ""] == "first")
        #expect(restored.scope(for: second.id)["name", default: ""] == "second")
        #expect(restored.scope(for: sheet.id)["flag", default: false])
        #expect(restored.scope(for: sheet.id)["count", default: 0] == 3)
        #expect(restored.scope(for: split.id)["index", default: 0] == 100)
        #expect(restored.scope(for: split.id)["index", default: "fallback"] == "fallback")
    }

    @Test func fieldsAreObservedIndividually() async {
        await confirmation("Editing another field leaves the name alone", expectedCount: 0) { changes in
            let fields = VisitScope()
            _ = withObservationTracking {
                fields["name", default: ""]
            } onChange: { changes() }
            fields["preview", default: false] = true
        }
        await confirmation("Editing the name notifies its reader") { changes in
            let fields = VisitScope()
            _ = withObservationTracking {
                fields["name", default: ""]
            } onChange: { changes() }
            fields["name", default: ""] = "edited"
        }
    }

    @Test func anExplicitNilSurvivesANonNilDefault() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let visit = Visit(product: 42)
        let session = try await Session.open(at: file, initial: Navigation(path: [visit]))
        let field = session.scope(for: visit.id)
        let fallback: Int? = 42
        #expect(field["value", default: fallback] == 42)
        field["value", default: fallback] = nil
        #expect(field["value", default: fallback] == nil)
        await session.flush()
        await session.close()
        let resumed = try await Session.open(at: file, initial: Navigation())
        #expect(resumed.scope(for: visit.id)["value", default: fallback] == nil)
    }

    @Test func registrationPromotesTheExistingScopeAndItsEdits() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let session = try await Session.open(at: file, initial: Navigation(), debounce: .seconds(60))
        let visit = Visit(product: 42)
        let scope = session.scope(for: visit.id)
        #expect(session.scope(for: visit.id) === scope)
        scope["body", default: ""] = "before registration"
        #expect(session.status == .saved)

        // An unrelated checkpoint must not contain the pending visit.
        session.navigation.browsing = true
        await session.flush()
        let before = try await Archive(file: file).load()
        #expect(before?.fields[visit.id] == nil)
        #expect(session.scope(for: visit.id) === scope)

        // An observer registered before promotion must still see the next edit.
        try await confirmation("The original field is still observed") { changes in
            _ = withObservationTracking {
                scope["body", default: ""]
            } onChange: { changes() }
            session.navigation.path.append(visit)
            #expect(session.scope(for: visit.id) === scope)
            await session.flush()
            let first = try await Archive(file: file).load()
            #expect(first?.fields[visit.id]?["body"]?.read(String.self) == "before registration")
            scope["body", default: ""] = "after registration"
        }
        #expect(session.status == .pending)
        await session.flush()
        await session.close()
        let second = try await Session.open(at: file, initial: Navigation())
        #expect(second.navigation.path == [visit])
        #expect(second.scope(for: visit.id)["body", default: ""] == "after registration")
    }

    @Test func anUnregisteredScopeDoesNotOutliveItsHolders() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let session = try await Session.open(at: file, initial: Navigation())
        let visit = Visit(product: 42)
        weak var abandoned: VisitScope?
        do {
            let scope = session.scope(for: visit.id)
            abandoned = scope
            scope["body", default: ""] = "abandoned"
            #expect(session.scope(for: visit.id) === scope)
        }
        #expect(abandoned == nil)
        session.navigation.path.append(visit)
        #expect(session.scope(for: visit.id)["body", default: ""].isEmpty)
        await session.flush()
        await session.close()
        let restored = try await Session.open(at: file, initial: Navigation())
        #expect(restored.scope(for: visit.id)["body", default: ""].isEmpty)
    }

    @Test func pendingDiagnosticRunsOnlyOnTheFirstWriteAndNotAfterRegistration() {
        var warnings = 0
        let pending = VisitScope(onFirstPendingWrite: { warnings += 1 })
        _ = pending["body", default: ""]
        #expect(warnings == 0)
        pending["body", default: ""] = "one"
        pending["body", default: ""] = "two"
        #expect(warnings == 1)

        let registered = VisitScope(onFirstPendingWrite: { warnings += 1 })
        // Even a session with saving disabled has registered the visit.
        registered.attach(onChange: nil)
        registered["body", default: ""] = "active"
        registered.detach()
        registered["body", default: ""] = "retired"
        #expect(warnings == 1)
    }

    @Test func lateCallbacksCannotReopenADeletedVisit() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let first = Visit(product: 1), second = Visit(product: 2)
        let session = try await Session.open(at: file, initial: Navigation(path: [first, second]))
        let old = session.scope(for: second.id)
        old["text", default: ""] = "unsaved"
        session.navigation.path.removeLast()
        #expect(old["text", default: ""] == "unsaved")
        // A redraw of the outgoing view can ask for the ID again. It must
        // never put the detached scope back into the registry.
        let next = session.scope(for: second.id)
        #expect(next !== old)
        #expect(next["text", default: ""].isEmpty)
        old["text", default: ""] = "late edit"
        await session.flush()
        let saved = try await Archive(file: file).load()
        #expect(saved?.fields[second.id] == nil)
        #expect(saved?.fields[first.id] != nil)
        old["text", default: ""] = "after dismissal"
        #expect(session.status == .saved)
        session.navigation.path.append(second)
        let new = session.scope(for: second.id)
        #expect(new === next)
        old["text", default: ""] = "stale"
        #expect(new["text", default: ""].isEmpty)
        #expect(new !== old)
        await session.flush()
        old["text", default: ""] = "after reopening"
        #expect(session.status == .saved)
        await session.close()
        let reopened = try await Session.open(at: file, initial: Navigation())
        #expect(reopened.scope(for: second.id)["text", default: ""].isEmpty)
    }

    @Test func aRetiredScopeDoesNotOutliveItsHolders() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let visit = Visit(product: 42)
        let session = try await Session.open(at: file, initial: Navigation(path: [visit]))
        weak var retired: VisitScope?
        do {
            let scope = session.scope(for: visit.id)
            retired = scope
            scope["body", default: ""] = "outgoing"
            session.navigation.path.removeLast()
            #expect(scope["body", default: ""] == "outgoing")
        }
        #expect(retired == nil)
        await session.flush()
        let saved = try await Archive(file: file).load()
        #expect(saved?.fields.isEmpty == true)
    }

    @Test func movingTheSameVisitKeepsItsScope() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let visit = Visit(product: 42)
        let session = try await Session.open(at: file, initial: Navigation(path: [visit]))
        let field = session.scope(for: visit.id)
        field["name", default: ""] = "retained"
        session.navigation = Navigation(selection: visit, browsing: true)
        #expect(session.scope(for: visit.id) === field)
        await session.flush()
        await session.close()
        let restored = try await Session.open(at: file, initial: Navigation())
        #expect(restored.scope(for: visit.id)["name", default: ""] == "retained")
    }

    @Test func automaticSaveAndUntouchedFieldsSurviveAnotherWrite() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let visit = Visit(product: 42)
        let session = try await Session.open(at: file, initial: Navigation(path: [visit]), debounce: .zero)
        let scope = session.scope(for: visit.id)
        scope["name", default: ""] = "auto"
        let deadline = ContinuousClock.now + .seconds(5)
        while session.status == .pending && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(session.status == .saved)
        await session.close()
        let next = try await Session.open(at: file, initial: Navigation())
        next.navigation.browsing = true
        await next.flush()
        await next.close()
        let last = try await Session.open(at: file, initial: Navigation())
        #expect(last.scope(for: visit.id)["name", default: ""] == "auto")
    }

    @Test func independentWritersAndOutOfOrderRevisions() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let a = Archive(file: file), b = Archive(file: dir.appendingPathComponent("other"))
        let clean = Checkpoint(navigation: Data(), fields: [:])
        let stale = Checkpoint(navigation: Data([1]), fields: [:])
        try await a.save(clean, revision: 2)
        try await b.save(stale, revision: 1)
        try await a.save(stale, revision: 1)
        let first = try await a.load(), second = try await b.load()
        #expect(first?.navigation == clean.navigation)
        #expect(second?.navigation == stale.navigation)
    }

    @Test func failedEncodingKeepsTheLastGoodCheckpointAndCanRecover() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let visit = Visit(product: 42)
        let session = try await Session.open(at: file, initial: Navigation(path: [visit]))
        let scope = session.scope(for: visit.id)
        scope["value", default: 0.0] = 3.0
        await session.flush()
        let good = try Data(contentsOf: file)
        scope["value", default: 0.0] = Double.nan
        await session.flush()
        #expect(session.status == .failed)
        #expect(session.lastError != nil)
        #expect(try Data(contentsOf: file) == good)
        scope["value", default: 0.0] = 4.0
        await session.flush()
        #expect(session.status == .saved)
        #expect(session.lastError == nil)
    }

    @Test func damagedCheckpointsMoveAsideAndFreshEditsSurviveRelaunch() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let malformedNavigation = Checkpoint(navigation: Data("{".utf8), fields: [:])
        var backups = [URL: Data]()
        for bytes in [Data("invalid".utf8), try JSONEncoder().encode(malformedNavigation)] {
            try bytes.write(to: file)
            let session = try await Session.open(at: file, initial: Navigation())
            guard case let .quarantined(backup, cause) = session.recovery else {
                Issue.record("Expected a quarantined checkpoint")
                return
            }
            #expect(cause is DecodingError)
            #expect(backup.deletingLastPathComponent().path == dir.path)
            #expect(backups[backup] == nil)
            backups[backup] = bytes
            #expect(!FileManager.default.fileExists(atPath: file.path))
            #expect(session.navigation == Navigation())
            let visit = Visit(product: 42)
            session.navigation.path = [visit]
            session.scope(for: visit.id)["body", default: ""] = "new edit"
            await session.flush()
            #expect(session.status == .saved)
            await session.close()
            let reopened = try await Session.open(at: file, initial: Navigation())
            #expect(reopened.recovery == nil)
            #expect(reopened.scope(for: visit.id)["body", default: ""] == "new edit")
            await reopened.close()
            for (path, expected) in backups {
                #expect(try Data(contentsOf: path) == expected)
            }
        }
    }

    @Test func unknownVersionDisablesWritesEvenWithAnUnrecognizedPayload() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let original = Data(#"{"version":99,"newFormat":[3,4]}"#.utf8)
        try original.write(to: file)
        let first = Visit(product: 1), next = Visit(product: 2)
        let session = try await Session.open(at: file, initial: Navigation(path: [first]))
        guard case .unsupportedVersion(99) = session.recovery else {
            Issue.record("Expected an unsupported format")
            return
        }
        #expect(session.status == .disabled)
        session.scope(for: first.id)["text", default: ""] = "first"
        let pending = session.scope(for: next.id)
        pending["text", default: ""] = "before registration"
        session.navigation.path = [next]
        #expect(session.scope(for: next.id) === pending)
        #expect(pending["text", default: ""] == "before registration")
        session.scope(for: next.id)["text", default: ""] = "second"
        #expect(session.scope(for: next.id)["text", default: ""] == "second")
        #expect(session.scope(for: first.id)["text", default: ""].isEmpty)
        await session.flush()
        #expect(session.status == .disabled)
        #expect(try Data(contentsOf: file) == original)
    }

    @Test func readFailureCannotOverwriteAFileThatBecomesAvailableLater() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        // A directory fails to read as a file even for a privileged test process.
        try FileManager.default.createDirectory(at: file, withIntermediateDirectories: true)
        let session = try await Session.open(at: file, initial: Navigation())
        guard case .unavailable = session.recovery else {
            Issue.record("Expected an unavailable checkpoint")
            return
        }
        #expect(session.status == .disabled)
        try FileManager.default.removeItem(at: file)
        let original = Data("available again".utf8)
        try original.write(to: file)
        let visit = Visit(product: 42)
        session.navigation.path = [visit]
        session.scope(for: visit.id)["draft", default: ""] = "unsaved"
        await session.flush()
        #expect(session.status == .disabled)
        #expect(try Data(contentsOf: file) == original)
    }

    @Test func aNewPostReplacesTheVisitEvenWithoutAnIntermediateDismissal() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        typealias Composer = Restoration<VisitID?>
        let first = VisitID()
        let session = try await Composer.open(at: file, initial: first)
        session.scope(for: first)["body", default: ""] = "unsent"
        await session.flush()

        await session.close()
        let resumed = try await Composer.open(at: file, initial: nil)
        #expect(resumed.navigation == first)
        let outgoing = resumed.scope(for: first)
        #expect(outgoing["body", default: ""] == "unsent")
        let next = VisitID()
        resumed.navigation = next
        #expect(outgoing["body", default: ""] == "unsent")
        let active = resumed.scope(for: next)
        #expect(active["body", default: ""].isEmpty)
        active["body", default: ""] = "second"
        outgoing["body", default: ""] = "late"
        await resumed.flush()

        await resumed.close()
        let reopened = try await Composer.open(at: file, initial: nil)
        #expect(reopened.navigation == next)
        #expect(reopened.scope(for: next)["body", default: ""] == "second")
        #expect(reopened.scope(for: first)["body", default: ""].isEmpty)
        reopened.navigation = nil
        await reopened.flush()
        let saved = try await Archive(file: file).load()
        #expect(saved?.fields.isEmpty == true)
        await reopened.close()
        let afterDiscard = try await Composer.open(at: file, initial: first)
        #expect(afterDiscard.navigation == nil)
    }
}
