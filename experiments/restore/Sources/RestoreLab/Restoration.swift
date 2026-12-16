import Foundation
import Observation

/// The app owns the navigation model. Hidden entries still belong to it.
protocol RestorableNavigation: Codable, Equatable, Sendable {
    init()
    var owners: Set<UUID> { get }
}

struct Checkpoint<Navigation: RestorableNavigation>: Codable, Sendable {
    var version = 1
    var navigation = Navigation()
    var fields: [UUID: [String: String]] = [:]
}

/// One writer per window. Revisions fence out superseded tasks, including a
/// delayed text save that wakes after the user has already left the screen.
actor Archive<Navigation: RestorableNavigation> {
    private let file: URL
    private var latest = 0

    init(file: URL) { self.file = file }

    func load() throws -> Checkpoint<Navigation> {
        let data: Data
        do {
            data = try Data(contentsOf: file)
        } catch CocoaError.fileReadNoSuchFile {
            return Checkpoint()
        }
        let value = try JSONDecoder().decode(Checkpoint<Navigation>.self, from: data)
        guard value.version == 1 else { throw CocoaError(.fileReadCorruptFile) }
        return value
    }

    func save(_ value: Checkpoint<Navigation>, revision: Int) throws {
        guard revision >= latest else { return }
        latest = revision
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(value).write(to: file, options: .atomic)
    }
}

@MainActor @Observable
final class Fields {
    private(set) var values: [String: String]
    @ObservationIgnored var changed: (() -> Void)?

    init(_ values: [String: String] = [:]) { self.values = values }

    subscript(key: String) -> String {
        get { values[key] ?? "" }
        set {
            guard self[key] != newValue else { return }
            values[key] = newValue
            changed?()
        }
    }
}

@MainActor @Observable
final class Restoration<Navigation: RestorableNavigation> {
    enum Status { case pending, saved, failed }

    var navigation: Navigation {
        didSet {
            guard oldValue != navigation else { return }
            reconcile()
            schedule(debounce: false)
        }
    }
    private(set) var status = Status.saved
    private let archive: Archive<Navigation>
    @ObservationIgnored private var scopes: [UUID: Fields] = [:]
    @ObservationIgnored private var revision = 0
    @ObservationIgnored private var pending: Task<Void, Never>?

    init(archive: Archive<Navigation>, restoring value: Checkpoint<Navigation>) {
        self.archive = archive
        navigation = value.navigation
        reconcile(restoring: value.fields)
    }

    /// A departing view can still be drawn during a pop transition.
    func fields(for id: UUID) -> Fields { scopes[id] ?? Fields() }

    private func reconcile(restoring values: [UUID: [String: String]] = [:]) {
        let owners = navigation.owners
        for id in Set(scopes.keys).subtracting(owners) {
            scopes.removeValue(forKey: id)?.changed = nil
        }
        for id in owners where scopes[id] == nil {
            let fields = Fields(values[id] ?? [:])
            fields.changed = { [weak self] in self?.schedule(debounce: true) }
            scopes[id] = fields
        }
    }

    private func schedule(debounce: Bool) {
        revision += 1
        status = .pending
        pending?.cancel()
        pending = Task { [weak self] in
            if debounce { try? await Task.sleep(for: .milliseconds(150)) }
            guard !Task.isCancelled else { return }
            await self?.save()
        }
    }

    func flush() async {
        pending?.cancel()
        if status != .saved { await save() }
    }

    private func save() async {
        let current = revision
        let value = Checkpoint(navigation: navigation, fields: scopes.mapValues(\.values))
        do {
            try await archive.save(value, revision: current)
            if revision == current { status = .saved }
        } catch {
            if revision == current { status = .failed }
        }
    }
}
