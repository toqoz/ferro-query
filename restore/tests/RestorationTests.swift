import Foundation
import Observation
import Testing
@testable import WhitRestore

private struct Visit: Codable, Hashable, Sendable {
    let product: Int
    var id = RestorationID()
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
            let fields = RestorationScope()
            _ = withObservationTracking {
                fields["name", default: ""]
            } onChange: { changes() }
            fields["preview", default: false] = true
        }
        await confirmation("Editing the name notifies its reader") { changes in
            let fields = RestorationScope()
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
        let resumed = try await Session.open(at: file, initial: Navigation())
        #expect(resumed.scope(for: visit.id)["value", default: fallback] == nil)
    }

    @Test func lateCallbacksCannotReopenADeletedVisit() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let first = Visit(product: 1), second = Visit(product: 2)
        let session = try await Session.open(at: file, initial: Navigation(path: [first, second]))
        let old = session.scope(for: second.id)
        old["text", default: ""] = "unsaved"
        session.navigation.path.removeLast()
        old["text", default: ""] = "late edit"
        await session.flush()
        let saved = try await Archive(file: file).load()
        #expect(saved?.fields[second.id] == nil)
        #expect(saved?.fields[first.id] != nil)
        session.navigation.path.append(second)
        let new = session.scope(for: second.id)
        old["text", default: ""] = "stale"
        #expect(new["text", default: ""].isEmpty)
        #expect(new !== old)
        await session.flush()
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
        let next = try await Session.open(at: file, initial: Navigation())
        next.navigation.browsing = true
        await next.flush()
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

    @Test func corruptAndFutureFilesArePreserved() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let future = Checkpoint(version: 99, navigation: try JSONEncoder().encode(Navigation()), fields: [:])
        for bytes in [Data("invalid".utf8), try JSONEncoder().encode(future)] {
            try bytes.write(to: file)
            do {
                _ = try await Session.open(at: file, initial: Navigation())
                Issue.record("Unexpectedly opened an invalid checkpoint")
            } catch {
                #expect(try Data(contentsOf: file) == bytes)
            }
        }
    }
}
