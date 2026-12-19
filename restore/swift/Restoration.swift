import Foundation
import Observation
#if canImport(OSLog)
import OSLog
private let restoreLog = Logger(subsystem: "dev.whit.restore", category: "checkpoint")
#endif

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
    /// Encoding (including custom Codable code) and file replacement are
    /// synchronous and can block. Run them on a dedicated serial queue so a
    /// slow disk or encoder never occupies a thread of the cooperative pool.
    private let queue = DispatchSerialQueue(label: "whit.restore.archive")

    nonisolated var unownedExecutor: UnownedSerialExecutor {
        queue.asUnownedSerialExecutor()
    }

    /// The serialized representation has the same v1 shape as Checkpoint,
    /// but structural equality does not depend on dictionary iteration order.
    private struct EncodedCheckpoint: Encodable, Equatable {
        let version = 1
        let navigation: Data
        let fields: [VisitID: [String: Data]]
    }

    private struct EncodedEdit {
        let edit: Field.Edit
        let bytes: Data
    }

    /// Distinguish retryable I/O from encoding failures, including errors
    /// thrown by a custom Codable implementation.
    struct WriteError: Error {
        let underlying: any Error
    }

    typealias Replace = @Sendable (Data, URL) throws -> Void

    private let file: URL
    private let replace: Replace
    private var lastSaved: EncodedCheckpoint?
    private var edits: [VisitID: [String: EncodedEdit]] = [:]
    private var latest: UInt64 = 0
    private let lease: FileLease?
    private var closed = false

    init(file: URL, lease: FileLease? = nil, replace: @escaping Replace = Archive.replaceFile) {
        self.file = lease?.file ?? file
        self.lease = lease
        self.replace = replace
    }

    static func replaceFile(_ bytes: Data, _ file: URL) throws {
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try bytes.write(to: file, options: .atomic)
    }

    func load() throws -> Checkpoint? {
        #if canImport(OSLog)
        var outcome = "failed"
        let started = ContinuousClock.now
        defer {
            let elapsed = started.duration(to: .now)
            restoreLog.debug("restore.load outcome=\(outcome, privacy: .public) duration=\(String(describing: elapsed), privacy: .public)")
        }
        #endif
        let data: Data
        do {
            data = try Data(contentsOf: file)
        } catch CocoaError.fileReadNoSuchFile {
            #if canImport(OSLog)
            outcome = "missing"
            #endif
            return nil
        }
        let checkpoint = try JSONDecoder().decode(Checkpoint.self, from: data)
        lastSaved = try encode(checkpoint)
        #if canImport(OSLog)
        outcome = "ok"
        #endif
        return checkpoint
    }

    func quarantine() throws -> URL {
        try Task.checkCancellation()
        let backup = file.deletingLastPathComponent()
            .appendingPathComponent(file.lastPathComponent + ".corrupt-" + UUID().uuidString)
        try FileManager.default.moveItem(at: file, to: backup)
        lastSaved = nil
        edits.removeAll()
        return backup
    }

    func save(_ value: Checkpoint, revision: UInt64) throws {
        guard !closed, revision >= latest else { return }
        latest = revision
        try write(value)
    }

    private func encode(_ value: Checkpoint) throws -> EncodedCheckpoint {
        var fields: [VisitID: [String: Data]] = [:]
        var next: [VisitID: [String: EncodedEdit]] = [:]
        for (id, slots) in value.fields {
            var encoded: [String: Data] = [:]
            for (key, field) in slots {
                switch field {
                case .bytes(let bytes):
                    encoded[key] = bytes
                case .edited(let edit):
                    let cached: EncodedEdit
                    if let previous = edits[id]?[key], previous.edit === edit {
                        cached = previous
                    } else {
                        cached = EncodedEdit(edit: edit, bytes: try edit.encode())
                    }
                    next[id, default: [:]][key] = cached
                    encoded[key] = cached.bytes
                }
            }
            fields[id] = encoded
        }
        // Keep only edits in this complete snapshot, even if the subsequent
        // disk write fails. Retired visits and replaced edits are not retained.
        edits = next
        return EncodedCheckpoint(navigation: value.navigation, fields: fields)
    }

    private func write(_ value: Checkpoint) throws {
        #if canImport(OSLog)
        var outcome = "failed"
        let started = ContinuousClock.now
        defer {
            let elapsed = started.duration(to: .now)
            restoreLog.debug("restore.write outcome=\(outcome, privacy: .public) duration=\(String(describing: elapsed), privacy: .public)")
        }
        #endif
        let encoded = try encode(value)
        guard encoded != lastSaved else {
            #if canImport(OSLog)
            outcome = "unchanged"
            #endif
            return
        }
        let bytes = try JSONEncoder().encode(encoded)
        do {
            try replace(bytes, file)
        } catch {
            throw WriteError(underlying: error)
        }
        lastSaved = encoded
        #if canImport(OSLog)
        outcome = "ok"
        #endif
    }

    /// No queued write can reach the checkpoint after ownership is released.
    func finish(_ value: Checkpoint?, discard: Bool) throws {
        guard !closed else { return }
        closed = true
        defer {
            edits.removeAll()
            lastSaved = nil
            lease?.release()
        }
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
            do {
                try reconcile()
                guard archive != nil else { return }
                send(.navigationChanged)
            } catch {
                encoded = nil
                send(.invalidNavigation, error: error)
            }
        }
    }
    public private(set) var status = Status.saved
    public private(set) var lastError: (any Error)?

    private let archive: Archive?
    /// The session holds its file's lease and can write next to it.
    var ownsCheckpoint: Bool { archive != nil }
    @ObservationIgnored private var saves: SavePolicy
    @ObservationIgnored private var scopes: [VisitID: VisitScope] = [:]
    @ObservationIgnored private var pendingScopes: [VisitID: WeakScope] = [:]
    @ObservationIgnored private var encoded: Data?
    @ObservationIgnored private var timer: Task<Void, Never>?
    @ObservationIgnored private var writing: Task<UInt64, Never>?
    @ObservationIgnored private var closing: Task<Void, Never>?

    /// Open with the initial state when restoration fails. Check recovery and
    /// status before indicating that edits will be saved. Cancellation and
    /// errors encoding the app's own initial state still propagate.
    /// Field edits wait for the quiet period or maximum delay, whichever
    /// comes first. Navigation changes and flush request an immediate save.
    public static func open(
        at file: URL, initial: Navigation, debounce: Duration = .seconds(1),
        maximumDelay: Duration = .seconds(5)
    ) async throws -> Restoration {
        try await open(at: file, initial: initial, debounce: debounce,
                       maximumDelay: maximumDelay, managed: false)
    }

    static func open(at file: URL, initial: Navigation, debounce: Duration = .seconds(1),
                     maximumDelay: Duration = .seconds(5), managed: Bool,
                     retryDelays: [Duration] = [.seconds(1), .seconds(2), .seconds(4)],
                     replace: @escaping Archive.Replace = Archive.replaceFile) async throws -> Restoration {
        try Task.checkCancellation()
        let lease: FileLease
        do {
            lease = try FileLease.acquire(file)
        } catch is FileLease.InUse {
            return try Restoration(archive: nil, navigation: initial, debounce: debounce,
                                   maximumDelay: maximumDelay, retryDelays: retryDelays, fields: [:], recovery: .inUse)
        } catch {
            return try Restoration(archive: nil, navigation: initial, debounce: debounce,
                                   maximumDelay: maximumDelay, retryDelays: retryDelays, fields: [:], recovery: .unavailable(error))
        }
        if managed {
            do { try ManagedStorage.markOpened(lease.file) }
            catch {
                lease.release()
                return try Restoration(archive: nil, navigation: initial, debounce: debounce,
                                       maximumDelay: maximumDelay, retryDelays: retryDelays, fields: [:], recovery: .unavailable(error))
            }
        }
        let archive = Archive(file: file, lease: lease, replace: replace)
        let recovery: RestorationRecovery?
        do {
            try Task.checkCancellation()
            if let saved = try await archive.load() {
                try Task.checkCancellation()
                let navigation = try JSONDecoder().decode(Navigation.self, from: saved.navigation)
                return try Restoration(archive: archive, navigation: navigation,
                                       debounce: debounce, maximumDelay: maximumDelay,
                                       retryDelays: retryDelays, fields: saved.fields, recovery: nil)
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
                               debounce: debounce, maximumDelay: maximumDelay,
                               retryDelays: retryDelays, fields: [:], recovery: recovery)
    }

    private init(archive: Archive?, navigation: Navigation, debounce: Duration,
                 maximumDelay: Duration, retryDelays: [Duration],
                 fields: [VisitID: [String: Field]], recovery: RestorationRecovery?) throws {
        self.recovery = recovery
        switch recovery {
        case .unavailable, .unsupportedVersion, .inUse: self.archive = nil
        case .quarantined, .windowIdentityReplaced, nil: self.archive = archive
        }
        self.navigation = navigation
        self.saves = SavePolicy(debounce: debounce, maximumDelay: maximumDelay, retryDelays: retryDelays)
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
        send(.fieldChanged)
    }

    // Only this driver touches the clock, timer and write task. The policy
    // has already decided whether the next step needs either resource.
    @discardableResult
    private func send(_ event: SavePolicy.Event, error: (any Error)? = nil) -> SavePolicy.Write? {
        let previous = saves.deadline
        let (next, report) = saves.transition(event, at: ContinuousClock.now)
        saves = next
        switch report {
        case .unchanged: break
        case .pending: status = .pending
        case .saved:
            status = .saved
            lastError = nil
        case .failed:
            if let error { failed(error) }
        }
        if previous != next.deadline {
            timer?.cancel()
            timer = nil
            if let wake = next.deadline {
                timer = Task { [weak self] in
                    do { try await ContinuousClock().sleep(until: wake) }
                    catch { return }
                    guard !Task.isCancelled else { return }
                    self?.send(.timer)
                }
            }
        }
        if writing == nil, let write = next.write, let archive {
            startSave(write.revision, to: archive)
            return write
        }
        return nil
    }

    private func startSave(_ current: UInt64, to archive: Archive) {
        let checkpoint: Checkpoint
        do {
            checkpoint = try snapshot(encoded ?? reconcile())
        } catch {
            send(.completed(.encodingFailure), error: error)
            return
        }
        status = .pending
        writing = Task { [weak self] in
            let error: (any Error)?
            do {
                try await archive.save(checkpoint, revision: current)
                error = nil
            } catch let failure {
                error = failure
            }
            return await self?.completed(revision: current, error: error) ?? current
        }
    }

    private func completed(revision current: UInt64, error: (any Error)?) async -> UInt64 {
        writing = nil
        if let io = error as? Archive.WriteError {
            // The shared task covers the retry even if preparing the newer
            // snapshot fails synchronously and creates no new write task.
            if let retry = send(.completed(.ioFailure), error: io.underlying),
               retry.kind == .sharedRetry {
                return await writing?.value ?? retry.revision
            }
        } else if let error {
            send(.completed(.encodingFailure), error: error)
        } else {
            send(.completed(.saved))
        }
        return current
    }

    /// Request an immediate save on scene deactivation or retry a failed write.
    /// Concurrent callers share one immediate retry after an I/O failure.
    public func flush() async {
        guard lifecycle == .open, archive != nil else { return }
        let target = saves.revision
        while lifecycle == .open {
            send(.flush)
            guard let writing else { return }
            if await writing.value >= target { return }
        }
    }

    /// The first close wins. Concurrent callers wait for the same completion.
    /// Discard removes the last checkpoint as well as unsaved edits.
    public func close(_ disposition: CloseDisposition = .save) async {
        if let closing { await closing.value; return }
        guard lifecycle == .open else { return }
        lifecycle = .closing
        send(.close)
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
                } catch {
                    failed((error as? Archive.WriteError)?.underlying ?? error)
                }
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

    private func failed(_ error: any Error) {
        lastError = error
        status = archive == nil ? .disabled : .failed
    }
}
