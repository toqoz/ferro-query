import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// The checkpoint can be replaced atomically. Its lock inode must remain stable.
final class FileLease: @unchecked Sendable {
    struct InUse: Error {}
    private final class Registry: @unchecked Sendable {
        let lock = NSLock()
        var paths = Set<String>()
    }
    private static let registry = Registry()
    let file: URL
    private var descriptor: Int32?

    static func acquire(_ url: URL) throws -> FileLease {
        let file = url.standardizedFileURL.resolvingSymlinksInPath()
        let path = file.path + ".lock"
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        return try registry.lock.withLock {
            guard !registry.paths.contains(path) else { throw InUse() }
            // Managed cleanup can unlink a lock while holding it. A process
            // that opened the old inode before the unlink must not treat its
            // lock as valid, so check that the path still names the same file.
            // Each retry follows another holder's unlink; a bounded number of
            // them keeps the registry lock from being held indefinitely.
            for _ in 0..<16 {
                let fd = open(path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0o600)
                guard fd >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
                guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
                    let code = POSIXErrorCode(rawValue: errno) ?? .EIO
                    _ = close(fd)
                    if code == .EWOULDBLOCK || code == .EAGAIN { throw InUse() }
                    throw POSIXError(code)
                }
                var held = stat(), named = stat()
                guard fstat(fd, &held) == 0 else {
                    let code = POSIXErrorCode(rawValue: errno) ?? .EIO
                    _ = close(fd)
                    throw POSIXError(code)
                }
                guard lstat(path, &named) == 0 else {
                    let code = POSIXErrorCode(rawValue: errno) ?? .EIO
                    _ = close(fd)
                    // Only a concurrent unlink is worth another attempt.
                    if code == .ENOENT { continue }
                    throw POSIXError(code)
                }
                guard named.st_dev == held.st_dev, named.st_ino == held.st_ino else {
                    _ = close(fd)
                    continue
                }
                registry.paths.insert(path)
                return FileLease(file: file, descriptor: fd)
            }
            throw InUse()
        }
    }

    /// Unlink the lock file, then release it. Use this only after removing
    /// everything the lock protects; acquirers recheck the inode they locked.
    func releaseRemovingLock() {
        Self.registry.lock.withLock {
            guard let fd = descriptor else { return }
            descriptor = nil
            _ = unlink(file.path + ".lock")
            _ = close(fd)
            Self.registry.paths.remove(file.path + ".lock")
        }
    }

    private init(file: URL, descriptor: Int32) {
        self.file = file
        self.descriptor = descriptor
    }

    func release() {
        Self.registry.lock.withLock {
            guard let fd = descriptor else { return }
            descriptor = nil
            _ = close(fd)
            Self.registry.paths.remove(file.path + ".lock")
        }
    }

    deinit { release() }
}
