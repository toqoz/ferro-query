import Foundation
import Observation

struct Checkpoint: Codable, Sendable {
    let version: Int
    let navigation: Data
    let fields: [VisitID: [String: Field]]

    init(navigation: Data, fields: [VisitID: [String: Field]]) {
        version = 1
        self.navigation = navigation
        self.fields = fields
    }

    struct UnsupportedVersion: Error { let version: Int }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        version = try container.decode(Int.self, forKey: .version)
        // A newer format can replace every other key in the envelope.
        guard version == 1 else { throw UnsupportedVersion(version: version) }
        navigation = try container.decode(Data.self, forKey: .navigation)
        fields = try container.decode([VisitID: [String: Field]].self, forKey: .fields)
    }
}

/// Explains why a session opened with the supplied initial navigation.
public enum RestorationRecovery: Sendable {
    /// A malformed checkpoint was moved aside. New changes can be saved.
    case quarantined(file: URL, cause: any Error)
    /// This session cannot write a different format over an existing file.
    case unsupportedVersion(Int)
    /// Reading or moving the checkpoint failed. The session stays in memory.
    case unavailable(any Error)
    /// Another session owns this checkpoint. This session stays in memory.
    case inUse
    /// A managed window had to choose a new identity because its file was owned.
    case windowIdentityReplaced
}

/// Each session exclusively owns its file. Revision order also protects
/// against a superseded save task reaching the actor after a later one.
actor Archive {
    private let file: URL
    private var latest: UInt64 = 0
    private let lease: FileLease?
    private var closed = false

    init(file: URL, lease: FileLease? = nil) {
        self.file = lease?.file ?? file
        self.lease = lease
    }

    func load() throws -> Checkpoint? {
        let data: Data
        do {
            data = try Data(contentsOf: file)
        } catch CocoaError.fileReadNoSuchFile {
            return nil
        }
        return try JSONDecoder().decode(Checkpoint.self, from: data)
    }

    func quarantine() throws -> URL {
        try Task.checkCancellation()
        let backup = file.deletingLastPathComponent()
            .appendingPathComponent(file.lastPathComponent + ".corrupt-" + UUID().uuidString)
        try FileManager.default.moveItem(at: file, to: backup)
        return backup
    }

    func save(_ value: Checkpoint, revision: UInt64) throws {
        guard !closed, revision >= latest else { return }
        latest = revision
        try write(value)
    }

    private func write(_ value: Checkpoint) throws {
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(value).write(to: file, options: .atomic)
    }

    /// No queued write can reach the checkpoint after ownership is released.
    func finish(_ value: Checkpoint?, discard: Bool) throws {
        guard !closed else { return }
        closed = true
        defer { lease?.release() }
        if discard {
            do { try FileManager.default.removeItem(at: file) }
            catch CocoaError.fileNoSuchFile {}
        } else if let value {
            try write(value)
        }
    }
}

@MainActor
private final class WeakScope {
    weak var value: VisitScope?
    init(_ value: VisitScope) { self.value = value }
}

/// One window's app-defined navigation model and temporary per-visit fields.
/// Use a different file for every account and window.
@MainActor @Observable
public final class Restoration<Navigation: Codable & Equatable & Sendable> {
    public enum Status { case pending, saved, failed, disabled }
    public enum Lifecycle { case open, closing, closed }
    public enum CloseDisposition: Sendable { case save, discard }

    public private(set) var lifecycle = Lifecycle.open

    /// One-time startup diagnostic. A successful save does not clear it.
    public internal(set) var recovery: RestorationRecovery?
    /// A managed storage cleanup error does not prevent opening the requested window.
    public internal(set) var maintenanceError: (any Error)?

    public var navigation: Navigation {
        didSet {
            guard lifecycle == .open, oldValue != navigation else { return }
            revision += 1
            pending?.cancel()
            do {
                let data = try reconcile()
                guard archive != nil else { return }
                let checkpoint = snapshot(data)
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

    private let archive: Archive?
    /// The session holds its file's lease and can write next to it.
    var ownsCheckpoint: Bool { archive != nil }
    private let debounce: Duration
    @ObservationIgnored private var scopes: [VisitID: VisitScope] = [:]
    @ObservationIgnored private var pendingScopes: [VisitID: WeakScope] = [:]
    @ObservationIgnored private var revision: UInt64 = 0
    @ObservationIgnored private var encoded: Data?
    @ObservationIgnored private var pending: Task<Void, Never>?
    @ObservationIgnored private var closing: Task<Void, Never>?

    /// Open with the initial state when restoration fails. Check recovery and
    /// status before indicating that edits will be saved. Cancellation and
    /// errors encoding the app's own initial state still propagate.
    public static func open(
        at file: URL, initial: Navigation, debounce: Duration = .milliseconds(150)
    ) async throws -> Restoration {
        try await open(at: file, initial: initial, debounce: debounce, managed: false)
    }

    static func open(at file: URL, initial: Navigation, debounce: Duration = .milliseconds(150),
                     managed: Bool) async throws -> Restoration {
        try Task.checkCancellation()
        let lease: FileLease
        do {
            lease = try FileLease.acquire(file)
        } catch is FileLease.InUse {
            return try Restoration(archive: nil, navigation: initial, debounce: debounce,
                                   fields: [:], recovery: .inUse)
        } catch {
            return try Restoration(archive: nil, navigation: initial, debounce: debounce,
                                   fields: [:], recovery: .unavailable(error))
        }
        if managed {
            do { try ManagedStorage.markOpened(lease.file) }
            catch {
                lease.release()
                return try Restoration(archive: nil, navigation: initial, debounce: debounce,
                                       fields: [:], recovery: .unavailable(error))
            }
        }
        let archive = Archive(file: file, lease: lease)
        let recovery: RestorationRecovery?
        do {
            try Task.checkCancellation()
            if let saved = try await archive.load() {
                try Task.checkCancellation()
                let navigation = try JSONDecoder().decode(Navigation.self, from: saved.navigation)
                return try Restoration(archive: archive, navigation: navigation,
                                       debounce: debounce, fields: saved.fields, recovery: nil)
            }
            recovery = nil
        } catch let error as Checkpoint.UnsupportedVersion {
            recovery = .unsupportedVersion(error.version)
        } catch let error as DecodingError {
            do {
                recovery = .quarantined(file: try await archive.quarantine(), cause: error)
            } catch {
                recovery = .unavailable(error)
            }
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            recovery = .unavailable(error)
        }
        try Task.checkCancellation()
        return try Restoration(archive: archive, navigation: initial,
                               debounce: debounce, fields: [:], recovery: recovery)
    }

    private init(archive: Archive?, navigation: Navigation, debounce: Duration,
                 fields: [VisitID: [String: Field]], recovery: RestorationRecovery?) throws {
        self.recovery = recovery
        switch recovery {
        case .unavailable, .unsupportedVersion, .inUse: self.archive = nil
        case .quarantined, .windowIdentityReplaced, nil: self.archive = archive
        }
        self.navigation = navigation
        self.debounce = debounce
        if self.archive == nil { status = .disabled }
        try reconcile(restoring: fields)
    }

    /// Return the active scope, or transient storage shared by holders of an
    /// unregistered ID. Registration promotes a live transient scope in place.
    /// A removed scope is never registered again.
    public func scope(for id: VisitID) -> VisitScope {
        if let scope = scopes[id] { return scope }
        if let scope = pendingScopes[id]?.value { return scope }
        prunePendingScopes()
        #if DEBUG
        let scope = VisitScope(onFirstPendingWrite: {
            print("WhitRestore warning: editing an unregistered visit. Fields remain in memory until registration.")
        })
        #else
        let scope = VisitScope()
        #endif
        pendingScopes[id] = WeakScope(scope)
        return scope
    }

    private func prunePendingScopes() {
        pendingScopes = pendingScopes.filter { $0.value.value != nil }
    }

    @discardableResult
    private func reconcile(restoring restored: [VisitID: [String: Field]] = [:]) throws -> Data {
        let payload = try EncodedNavigation(navigation)
        encoded = payload.data
        for id in Set(scopes.keys).subtracting(payload.owners) {
            scopes.removeValue(forKey: id)?.detach()
        }
        for id in payload.owners where scopes[id] == nil {
            // Promote the object already used by the view, including its slots
            // and any edits made before the ID entered navigation.
            let scope = pendingScopes.removeValue(forKey: id)?.value
                ?? VisitScope(restored[id] ?? [:])
            if archive != nil {
                scope.attach { [weak self] in self?.schedule() }
            } else {
                scope.attach(onChange: nil)
            }
            scopes[id] = scope
        }
        prunePendingScopes()
        return payload.data
    }

    private func schedule() {
        guard lifecycle == .open else { return }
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
        guard lifecycle == .open else { return }
        pending?.cancel()
        if status == .pending || status == .failed { await save() }
    }

    /// The first close wins. Concurrent callers wait for the same completion.
    /// Discard removes the last checkpoint as well as unsaved edits.
    public func close(_ disposition: CloseDisposition = .save) async {
        if let closing { await closing.value; return }
        guard lifecycle == .open else { return }
        lifecycle = .closing
        revision += 1
        pending?.cancel()
        pending = nil
        var value: Checkpoint?
        var preparationError: (any Error)?
        if disposition == .save, archive != nil {
            do { value = try snapshot(encoded ?? reconcile()) }
            catch { preparationError = error }
        }
        for scope in scopes.values { scope.detach() }
        for scope in pendingScopes.values { scope.value?.detach() }
        let task = Task {
            if let archive {
                do {
                    try await archive.finish(value, discard: disposition == .discard)
                    if let preparationError { failed(preparationError) }
                    else { status = .saved; lastError = nil }
                } catch { failed(error) }
            }
            lifecycle = .closed
        }
        closing = task
        await task.value
        closing = nil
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
        guard lifecycle == .open, let archive else { return }
        do {
            try await archive.save(value, revision: current)
            if lifecycle == .open, revision == current {
                lastError = nil
                status = .saved
            }
        } catch {
            if lifecycle == .open, revision == current { failed(error) }
        }
    }

    private func failed(_ error: any Error) {
        lastError = error
        status = archive == nil ? .disabled : .failed
    }
}
