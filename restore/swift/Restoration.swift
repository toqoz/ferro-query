import Foundation
import Observation

struct Checkpoint: Codable, Sendable {
    var version = 1
    let navigation: Data
    let fields: [RestorationID: [String: Field]]
}

/// Each session exclusively owns its file. Revision order also protects
/// against a superseded save task reaching the actor after a later one.
actor Archive {
    private let file: URL
    private var latest: UInt64 = 0

    init(file: URL) { self.file = file }

    func load() throws -> Checkpoint? {
        let data: Data
        do {
            data = try Data(contentsOf: file)
        } catch CocoaError.fileReadNoSuchFile {
            return nil
        }
        let saved = try JSONDecoder().decode(Checkpoint.self, from: data)
        guard saved.version == 1 else { throw CocoaError(.fileReadCorruptFile) }
        return saved
    }

    func save(_ value: Checkpoint, revision: UInt64) throws {
        guard revision >= latest else { return }
        latest = revision
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(value).write(to: file, options: .atomic)
    }
}

/// One window's app-defined navigation model and temporary per-visit fields.
/// Use a different file for every account and window.
@MainActor @Observable
public final class Restoration<Navigation: Codable & Equatable & Sendable> {
    public enum Status { case pending, saved, failed }

    public var navigation: Navigation {
        didSet {
            guard oldValue != navigation else { return }
            revision += 1
            pending?.cancel()
            do {
                let checkpoint = snapshot(try reconcile())
                let current = revision
                status = .pending
                Task { await persist(checkpoint, revision: current) }
            } catch {
                encoded = nil
                failed(error)
            }
        }
    }
    public private(set) var status = Status.saved
    public private(set) var lastError: (any Error)?

    private let archive: Archive
    private let debounce: Duration
    @ObservationIgnored private var scopes: [RestorationID: RestorationScope] = [:]
    @ObservationIgnored private var revision: UInt64 = 0
    @ObservationIgnored private var encoded: Data?
    @ObservationIgnored private var pending: Task<Void, Never>?

    /// Load before presenting editable UI. A missing file uses the supplied
    /// initial state. Malformed and incompatible files are left untouched.
    public static func open(
        at file: URL, initial: Navigation, debounce: Duration = .milliseconds(150)
    ) async throws -> Restoration {
        let archive = Archive(file: file)
        let saved = try await archive.load()
        try Task.checkCancellation()
        let navigation = try saved.map { try JSONDecoder().decode(Navigation.self, from: $0.navigation) }
        return try Restoration(archive: archive, navigation: navigation ?? initial,
                               debounce: debounce, fields: saved?.fields ?? [:])
    }

    private init(archive: Archive, navigation: Navigation, debounce: Duration,
                 fields: [RestorationID: [String: Field]]) throws {
        self.archive = archive
        self.navigation = navigation
        self.debounce = debounce
        try reconcile(restoring: fields)
    }

    /// During an exit animation a departing view can still request its scope.
    /// An ID absent from the navigation model only receives transient storage.
    public func scope(for id: RestorationID) -> RestorationScope {
        scopes[id] ?? RestorationScope()
    }

    @discardableResult
    private func reconcile(restoring restored: [RestorationID: [String: Field]] = [:]) throws -> Data {
        let payload = try EncodedNavigation(navigation)
        encoded = payload.data
        for id in Set(scopes.keys).subtracting(payload.owners) {
            scopes.removeValue(forKey: id)?.changed = nil
        }
        for id in payload.owners where scopes[id] == nil {
            let scope = RestorationScope(restored[id] ?? [:])
            scope.changed = { [weak self] in self?.schedule() }
            scopes[id] = scope
        }
        return payload.data
    }

    private func schedule() {
        revision += 1
        pending?.cancel()
        status = .pending
        pending = Task { [weak self, debounce] in
            try? await Task.sleep(for: debounce)
            guard !Task.isCancelled else { return }
            await self?.save()
        }
    }

    /// Request an immediate save on scene deactivation or retry a failed write.
    public func flush() async {
        pending?.cancel()
        if status != .saved { await save() }
    }

    private func snapshot(_ data: Data) -> Checkpoint {
        Checkpoint(navigation: data, fields: scopes.mapValues(\.snapshot))
    }

    private func save() async {
        do {
            let data = try encoded ?? reconcile()
            await persist(snapshot(data), revision: revision)
        } catch {
            failed(error)
        }
    }

    private func persist(_ value: Checkpoint, revision current: UInt64) async {
        do {
            try await archive.save(value, revision: current)
            if revision == current {
                lastError = nil
                status = .saved
            }
        } catch {
            if revision == current { failed(error) }
        }
    }

    private func failed(_ error: any Error) {
        lastError = error
        status = .failed
    }
}
