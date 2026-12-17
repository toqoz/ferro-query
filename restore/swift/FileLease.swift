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
            let fd = open(path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0o600)
            guard fd >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
            guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
                let code = POSIXErrorCode(rawValue: errno) ?? .EIO
                _ = close(fd)
                if code == .EWOULDBLOCK || code == .EAGAIN { throw InUse() }
                throw POSIXError(code)
            }
            registry.paths.insert(path)
            return FileLease(file: file, descriptor: fd)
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
