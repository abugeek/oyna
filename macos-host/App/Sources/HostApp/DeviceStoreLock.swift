import Foundation

/// Advisory exclusive lock on the shared device identity directory.
///
/// The app and the CLI can both serve, and both read the same trusted-device
/// store. Running both at once on one identity is not a supported state, so the
/// second process refuses to start instead of corrupting the store. `flock` is
/// released by the kernel when the process dies, which is why it is used in
/// preference to a pid file.
public final class DeviceStoreLock {
    private var descriptor: Int32 = -1
    private let path: String

    public enum Failure: Error, CustomStringConvertible {
        case alreadyHeld(String)
        case cannotOpen(String, Int32)

        public var description: String {
            switch self {
            case .alreadyHeld(let path):
                return "another Oyna host is already using this identity (\(path))"
            case .cannotOpen(let path, let code):
                return "cannot open the identity lock \(path): \(String(cString: strerror(code)))"
            }
        }
    }

    public init(deviceDirectory: URL) {
        path = deviceDirectory.appendingPathComponent("device.lock").path
    }

    deinit {
        release()
    }

    public func acquire() throws {
        guard descriptor < 0 else { return }
        let fd = open(path, O_CREAT | O_RDWR, 0o600)
        guard fd >= 0 else { throw Failure.cannotOpen(path, errno) }
        guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
            let code = errno
            close(fd)
            if code == EWOULDBLOCK { throw Failure.alreadyHeld(path) }
            throw Failure.cannotOpen(path, code)
        }
        descriptor = fd
    }

    public func release() {
        guard descriptor >= 0 else { return }
        flock(descriptor, LOCK_UN)
        close(descriptor)
        descriptor = -1
    }
}
