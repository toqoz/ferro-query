import Foundation
#if canImport(CryptoKit)
import CryptoKit
#endif

/// Managed checkpoints have a lock, a separate last-opened marker and, on iOS,
/// the scene session that owns them. Neither a field edit nor an atomic
/// checkpoint replacement changes the date or the binding.
///
/// Every cleanup follows one rule: only the holder of a window's lease deletes
/// that window's files, and it decides from what it reads after acquiring the
/// lease, or from facts that cannot change back (a discarded scene session
/// never returns). A directory listing or any other earlier read only nominates
/// windows to try. The holder deletes the lock file last; `FileLease` accepts a
/// lock only while its path still names the locked file.
struct ManagedStorage: Sendable {
    let directory: URL
    static let retention: TimeInterval = 90 * 24 * 60 * 60

    #if canImport(CryptoKit)
    static func forOwner(_ owner: String) throws -> Self {
        var directory = URL.applicationSupportDirectory.appending(path: "WhitRestore", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        let digest = SHA256.hash(data: Data(owner.utf8)).map { String(format: "%02x", $0) }.joined()
        return Self(directory: directory.appending(path: digest, directoryHint: .isDirectory))
    }
    #endif

    func file(for window: UUID) -> URL {
        directory.appendingPathComponent(window.uuidString + ".json")
    }

    private static func marker(_ file: URL) -> URL {
        file.appendingPathExtension("opened")
    }

    static func markOpened(_ file: URL, at date: Date = Date()) throws {
        try JSONEncoder().encode(date).write(to: marker(file), options: .atomic)
    }

    private static func sceneBinding(_ file: URL) -> URL {
        file.appendingPathExtension("scene")
    }

    /// Record the scene session that owns a window. Call this while holding the
    /// window's lease. A window without a binding is subject only to expiry.
    static func bind(_ file: URL, toScene scene: String) throws {
        let data = Data(scene.utf8)
        let binding = sceneBinding(file)
        if (try? Data(contentsOf: binding)) == data { return }
        try data.write(to: binding, options: .atomic)
    }

    private static func boundScene(_ file: URL) -> String? {
        guard let data = try? Data(contentsOf: sceneBinding(file)), !data.isEmpty else { return nil }
        return String(data: data, encoding: .utf8)
    }

    /// A report of deliberately skipped windows; callers can retry after their
    /// owners have closed. Other errors are thrown, never silently overwritten.
    func removeSavedState(acquireLease: (URL) throws -> FileLease = FileLease.acquire) throws -> [UUID] {
        try clean(Array(entries().keys), acquireLease: acquireLease, nominate: { _ in true }, confirm: { _ in true })
    }

    /// Remove checkpoints last opened before the retention period, and locks
    /// that earlier versions left without a checkpoint.
    @discardableResult
    func prune(now: Date = Date(), acquireLease: (URL) throws -> FileLease = FileLease.acquire) throws -> [UUID] {
        let cutoff = now.addingTimeInterval(-Self.retention)
        let entries = try self.entries()
        let expired = try clean(
            entries.filter { $0.value.contains(".json.opened") }.map(\.key), acquireLease: acquireLease,
            // Do not lease recent windows: that could collide with an opener.
            nominate: { Self.isExpired($0, before: cutoff) },
            confirm: { target in
                // An opener may have renewed the marker before the lease.
                guard Self.isExpired(target, before: cutoff) else { return false }
                // Preserve checkpoints in an unknown future format.
                do {
                    let data = try Data(contentsOf: target)
                    guard let envelope = try? JSONDecoder().decode(Version.self, from: data),
                          envelope.version == 1 else { return false }
                } catch CocoaError.fileReadNoSuchFile {
                    // A marker may exist before the first checkpoint.
                } catch { return false }
                return true
            })
        // Every open writes a marker under the lease, so a window with none of
        // these files can never be restored.
        let restorable: (URL) -> Bool = { target in
            [target, Self.marker(target), Self.sceneBinding(target)]
                .contains { FileManager.default.fileExists(atPath: $0.path) }
        }
        let stale = try clean(
            entries.filter { $0.value.isDisjoint(with: [".json", ".json.opened", ".json.scene"]) }.map(\.key),
            acquireLease: acquireLease, nominate: { _ in true }, confirm: { !restorable($0) })
        return expired + stale
    }

    /// The scene session recorded for each bound window, read before the
    /// open sessions. See `discardClosedScenes(_:open:)`.
    struct SceneBindings: Sendable {
        fileprivate let scenes: [UUID: String]
    }

    func sceneBindings() throws -> SceneBindings {
        var scenes = [UUID: String]()
        for (window, suffixes) in try entries() where suffixes.contains(".json.scene") {
            if let scene = Self.boundScene(file(for: window)) { scenes[window] = scene }
        }
        return SceneBindings(scenes: scenes)
    }

    /// Remove windows whose scene session the system has discarded, for example
    /// after the user closed the window in the app switcher. Nothing can restore
    /// such a window again, whatever its format. Windows without a binding
    /// (explicit IDs, checkpoints from earlier versions) are left to expiry.
    ///
    /// Read `open` after `bindings`. A session named by a binding then existed
    /// before the open sessions were read, so if it is not open it has been
    /// discarded for good. A session created later cannot be judged closed:
    /// its binding was not read. Under the lease, the binding must still name
    /// the session that was judged closed.
    @discardableResult
    func discardClosedScenes(_ bindings: SceneBindings, open: Set<String>,
                             acquireLease: (URL) throws -> FileLease = FileLease.acquire) throws -> [UUID] {
        let discarded = bindings.scenes.filter { !open.contains($0.value) }
        let stillDiscarded: (URL) -> Bool = { target in
            guard let window = UUID(uuidString: String(target.lastPathComponent.prefix(36))),
                  let scene = discarded[window] else { return false }
            return Self.boundScene(target) == scene
        }
        return try clean(Array(discarded.keys), acquireLease: acquireLease,
                         nominate: { _ in true }, confirm: stillDiscarded)
    }

    /// Both steps in order, for callers that can read the open sessions here.
    @discardableResult
    func discardClosedScenes(open: () -> Set<String>,
                             acquireLease: (URL) throws -> FileLease = FileLease.acquire) throws -> [UUID] {
        let bindings = try sceneBindings()
        return try discardClosedScenes(bindings, open: open(), acquireLease: acquireLease)
    }

    /// Run the host's cleanup off the main actor, reading the open sessions on
    /// the main actor between the two scene steps. Returns the first error;
    /// cleanup never prevents opening a window.
    static func maintain(_ storage: ManagedStorage,
                         openScenes: (@MainActor @Sendable () -> Set<String>)?) async -> (any Error)? {
        var failure: (any Error)? = await Task.detached {
            do { try storage.prune(); return nil } catch { return error }
        }.value
        guard let openScenes else { return failure }
        do {
            let bindings = try await Task.detached { try storage.sceneBindings() }.value
            let open = await openScenes()
            _ = try await Task.detached { try storage.discardClosedScenes(bindings, open: open) }.value
        } catch {
            failure = failure ?? error
        }
        return failure
    }

    /// Each window's files, keyed by the suffix after its UUID, in one listing.
    /// The result only nominates windows; see the type's cleanup rule.
    private func entries() throws -> [UUID: Set<String>] {
        var entries = [UUID: Set<String>]()
        for name in try names() where name.count >= 41 {
            let suffix = String(name.dropFirst(36))
            guard suffix.hasPrefix(".json"), let window = UUID(uuidString: String(name.prefix(36))) else { continue }
            entries[window, default: []].insert(suffix)
        }
        return entries
    }

    private func names() throws -> [String] {
        do {
            return try FileManager.default.contentsOfDirectory(atPath: directory.path)
        } catch CocoaError.fileReadNoSuchFile {
            return []
        }
    }

    /// The only place that deletes managed files. `nominate` may use earlier
    /// reads to avoid leasing windows needlessly; `confirm` and the list of
    /// files to delete use only what is read after the lease.
    private func clean(_ windows: [UUID], acquireLease: (URL) throws -> FileLease,
                       nominate: (URL) -> Bool, confirm: (URL) -> Bool) throws -> [UUID] {
        var busy = [UUID]()
        for window in windows.sorted(by: { $0.uuidString < $1.uuidString }) {
            let target = file(for: window)
            guard nominate(target) else { continue }
            let lease: FileLease
            do { lease = try acquireLease(target) }
            catch is FileLease.InUse { busy.append(window); continue }
            guard confirm(target) else { lease.release(); continue }
            do {
                try Self.removeIfPresent(target)
                try Self.removeIfPresent(Self.marker(target))
                // Backups belong to this window. List them under the lease: a
                // session may have quarantined a file after the first listing.
                let prefix = target.lastPathComponent + ".corrupt-"
                for name in try names() where name.hasPrefix(prefix) {
                    try Self.removeIfPresent(directory.appendingPathComponent(name))
                }
                // Remove the binding after the files it protects, so an
                // interrupted cleanup is retried.
                try Self.removeIfPresent(Self.sceneBinding(target))
            } catch {
                lease.release()
                throw error
            }
            // Nothing is left to protect. Removing the lock keeps the directory
            // proportional to restorable windows.
            lease.releaseRemovingLock()
        }
        return busy
    }

    private static func isExpired(_ file: URL, before cutoff: Date) -> Bool {
        // Missing or unreadable markers are not evidence of expiry.
        guard let data = try? Data(contentsOf: marker(file)),
              let opened = try? JSONDecoder().decode(Date.self, from: data) else { return false }
        return opened <= cutoff
    }

    private struct Version: Decodable { let version: Int }

    private static func removeIfPresent(_ file: URL) throws {
        do { try FileManager.default.removeItem(at: file) }
        catch CocoaError.fileNoSuchFile {}
    }
}
