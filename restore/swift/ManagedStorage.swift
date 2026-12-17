import Foundation
#if canImport(CryptoKit)
import CryptoKit
#endif

/// Managed checkpoints have a stable lock and a separate last-opened marker.
/// Neither a field edit nor an atomic checkpoint replacement changes this date.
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

    /// A report of deliberately skipped windows; callers can retry after their
    /// owners have closed. Other errors are thrown, never silently overwritten.
    func removeSavedState() throws -> [UUID] {
        try clean(expiredBefore: nil)
    }

    @discardableResult
    func prune(now: Date = Date()) throws -> [UUID] {
        try clean(expiredBefore: now.addingTimeInterval(-Self.retention))
    }

    private func clean(expiredBefore cutoff: Date?) throws -> [UUID] {
        let files: [URL]
        do {
            files = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        } catch CocoaError.fileReadNoSuchFile {
            return []
        }
        let windows = Set(files.compactMap { url -> UUID? in
            let name = url.lastPathComponent
            guard name.count >= 41, String(name.dropFirst(36).prefix(5)) == ".json" else { return nil }
            return UUID(uuidString: String(name.prefix(36)))
        })
        var busy = [UUID]()
        for window in windows.sorted(by: { $0.uuidString < $1.uuidString }) {
            let target = file(for: window)
            let lease: FileLease
            do { lease = try FileLease.acquire(target) }
            catch is FileLease.InUse { busy.append(window); continue }
            defer { lease.release() }
            if let cutoff {
                // No marker, unreadable marker or future format: preserve it.
                guard let data = try? Data(contentsOf: Self.marker(target)),
                      let opened = try? JSONDecoder().decode(Date.self, from: data),
                      opened <= cutoff else { continue }
                do {
                    let data = try Data(contentsOf: target)
                    guard let envelope = try? JSONDecoder().decode(Version.self, from: data),
                          envelope.version == 1 else { continue }
                } catch CocoaError.fileReadNoSuchFile {
                    // A marker may exist before the first checkpoint.
                } catch { continue }
            }
            try Self.removeIfPresent(target)
            try Self.removeIfPresent(Self.marker(target))
            // Backups belong to this window. Never remove the lock file or directory.
            let prefix = target.lastPathComponent + ".corrupt-"
            let siblings = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            for item in siblings where item.lastPathComponent.hasPrefix(prefix) {
                try Self.removeIfPresent(item)
            }
        }
        return busy
    }

    private struct Version: Decodable { let version: Int }

    private static func removeIfPresent(_ file: URL) throws {
        do { try FileManager.default.removeItem(at: file) }
        catch CocoaError.fileNoSuchFile {}
    }
}
