import Foundation
#if canImport(CryptoKit)
import CryptoKit
#endif

/// Managed checkpoints have a stable lock, a separate last-opened marker and,
/// on iOS, the scene session that owns them. Neither a field edit nor an
/// atomic checkpoint replacement changes the date or the binding.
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
    func removeSavedState() throws -> [UUID] {
        let entries = try self.entries()
        return try clean(entries, windows: Array(entries.keys), acquireLease: FileLease.acquire,
                         candidate: { _ in true }, confirm: { _ in true })
    }

    /// Remove checkpoints last opened before the retention period, and locks
    /// left without a checkpoint by earlier versions. Each step reads only
    /// the files of windows that still have something to clean up.
    @discardableResult
    func prune(now: Date = Date(), acquireLease: (URL) throws -> FileLease = FileLease.acquire) throws -> [UUID] {
        let cutoff = now.addingTimeInterval(-Self.retention)
        let entries = try self.entries()
        let expired = try clean(
            entries, windows: entries.filter { $0.value.contains(".json.opened") }.map(\.key),
            acquireLease: acquireLease,
            // Filter before acquiring a lease: pruning must not contend with
            // another window that is opening a nonexpired checkpoint.
            candidate: { Self.isExpired($0, before: cutoff) },
            confirm: { target in
                // An opener may have renewed the marker between the unlocked
                // read and lease acquisition. Verify it again before deleting.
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
        // Every open writes a marker under the lease, so a lock without a
        // checkpoint, marker or binding belongs to no window that can restore.
        let orphans = entries.filter { $0.value.isDisjoint(with: Self.owned) }.map(\.key)
        let stale = try clean(entries, windows: orphans, acquireLease: acquireLease, candidate: { _ in true },
                              confirm: { target in
                                  ![target, Self.marker(target), Self.sceneBinding(target)]
                                      .contains { FileManager.default.fileExists(atPath: $0.path) }
                              })
        return expired + stale
    }

    /// Remove windows whose scene session the system has discarded, for example
    /// after the user closed the window in the app switcher. Nothing can restore
    /// such a window again, whatever its format. Windows without a binding
    /// (explicit IDs, checkpoints from earlier versions) are left to expiry.
    @discardableResult
    func discardClosedScenes(open: Set<String>,
                             acquireLease: (URL) throws -> FileLease = FileLease.acquire) throws -> [UUID] {
        let closed: (URL) -> Bool = { target in
            guard let scene = Self.boundScene(target) else { return false }
            return !open.contains(scene)
        }
        let entries = try self.entries()
        // Recheck after leasing: an opener may have rebound the window.
        return try clean(entries, windows: entries.filter { $0.value.contains(".json.scene") }.map(\.key),
                         acquireLease: acquireLease, candidate: closed, confirm: closed)
    }

    /// Run the host's cleanup off the main actor. Returns the first error;
    /// cleanup never prevents opening a window.
    static func maintain(_ storage: ManagedStorage, openScenes: Set<String>?) async -> (any Error)? {
        await Task.detached {
            var failure: (any Error)?
            do { try storage.prune() } catch { failure = error }
            if let openScenes {
                do { try storage.discardClosedScenes(open: openScenes) } catch { failure = failure ?? error }
            }
            return failure
        }.value
    }

    /// Files that keep a window restorable. Its lock and backups do not.
    private static let owned: Set<String> = [".json", ".json.opened", ".json.scene"]

    /// Each window's files, keyed by the suffix after its UUID, in one listing.
    private func entries() throws -> [UUID: Set<String>] {
        let names: [String]
        do {
            names = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        } catch CocoaError.fileReadNoSuchFile {
            return [:]
        }
        var entries = [UUID: Set<String>]()
        for name in names where name.count >= 41 {
            let suffix = String(name.dropFirst(36))
            guard suffix.hasPrefix(".json"), let window = UUID(uuidString: String(name.prefix(36))) else { continue }
            entries[window, default: []].insert(suffix)
        }
        return entries
    }

    private func clean(_ entries: [UUID: Set<String>], windows: [UUID],
                       acquireLease: (URL) throws -> FileLease,
                       candidate: (URL) -> Bool, confirm: (URL) -> Bool) throws -> [UUID] {
        var busy = [UUID]()
        for window in windows.sorted(by: { $0.uuidString < $1.uuidString }) {
            let target = file(for: window)
            guard candidate(target) else { continue }
            let lease: FileLease
            do { lease = try acquireLease(target) }
            catch is FileLease.InUse { busy.append(window); continue }
            guard confirm(target) else { lease.release(); continue }
            do {
                try Self.removeIfPresent(target)
                try Self.removeIfPresent(Self.marker(target))
                // Backups belong to this window.
                for suffix in entries[window, default: []] where suffix.hasPrefix(".json.corrupt-") {
                    try Self.removeIfPresent(directory.appendingPathComponent(window.uuidString + suffix))
                }
                // Remove the binding after the files it protects, so an
                // interrupted cleanup is retried.
                try Self.removeIfPresent(Self.sceneBinding(target))
            } catch {
                lease.release()
                throw error
            }
            // Nothing is left to protect. Removing the lock keeps the directory,
            // and the work on every open, proportional to restorable windows.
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
