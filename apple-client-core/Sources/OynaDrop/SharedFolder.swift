import Darwin
import Foundation

/// Enumerate and open relative to one directory descriptor. No remote names are used.
/// A folder is a snapshot, never a grant to read future contents of a directory.
enum SharedFolder {
    static func load(_ url: URL) throws -> [(String, Data)] {
        let scope = url.startAccessingSecurityScopedResource()
        defer { if scope { url.stopAccessingSecurityScopedResource() } }
        let root = open(url.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard root >= 0 else { throw CocoaError(.fileReadNoPermission) }
        guard let dir = fdopendir(root) else { close(root); throw CocoaError(.fileReadUnknown) }
        defer { closedir(dir) }
        var files: [(String, Data)] = []
        var total = 0
        for _ in 0..<1024 {
            errno = 0
            guard let entry = readdir(dir) else {
                guard errno == 0, !files.isEmpty else { throw CocoaError(.fileReadUnknown) }
                return files
            }
            let name = withUnsafeBytes(of: entry.pointee.d_name) { buffer in
                String(bytes: buffer.prefix(Int(entry.pointee.d_namlen)), encoding: .utf8)
            }
            guard let name, !name.hasPrefix("."), !name.contains("/") else { continue }
            var before = stat()
            guard fstatat(root, name, &before, AT_SYMLINK_NOFOLLOW) == 0,
                  before.st_mode & S_IFMT == S_IFREG, before.st_nlink == 1,
                  before.st_flags & UInt32(UF_HIDDEN) == 0 else { continue }
            let fd = openat(root, name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
            guard fd >= 0 else { throw CocoaError(.fileReadNoPermission) }
            let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
            defer { try? file.close() }
            var info = stat()
            guard fstat(fd, &info) == 0, info.st_ino == before.st_ino, info.st_dev == before.st_dev,
                  info.st_mode & S_IFMT == S_IFREG, info.st_nlink == 1, info.st_size <= 8_388_608,
                  files.count < 32, total + Int(info.st_size) <= 16_777_216 else { throw CocoaError(.fileReadTooLarge) }
            let data = try file.read(upToCount: 8_388_609) ?? Data()
            guard data.count == info.st_size else { throw CocoaError(.fileReadUnknown) }
            total += data.count
            files.append((name, data))
        }
        throw CocoaError(.fileReadTooLarge)
    }
}
