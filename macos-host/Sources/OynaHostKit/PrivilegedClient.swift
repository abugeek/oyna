import Foundation

/// The app-side client for `oyna-privileged` (plan 02 M2).
///
/// The daemon is a launchd system daemon registered with
/// `SMAppService.daemon`, so the first call may cause launchd to start it and
/// macOS may ask the person to approve it in Login Items. Calls are synchronous
/// with a timeout because every one of them comes from a person pressing a
/// toggle, and an unanswered toggle is worse than an error.
public struct PrivilegedClient {
    private let serviceName: String
    private let timeout: TimeInterval

    public init(serviceName: String = privilegedServiceName, timeout: TimeInterval = 15) {
        self.serviceName = serviceName
        self.timeout = timeout
    }

    /// Installs the login-window agent; returns the helper's public key.
    public func installLoginWindow(hostPublicKey: Data, advertisingKey: Data) throws -> PrivilegedReply {
        let installed = try perform(
            .installLoginWindow(hostPublicKey: hostPublicKey, advertisingKey: advertisingKey)
        )
        switch installed {
        case .installed, .failed:
            return installed
        case .removed, .pong, .wakeForNetwork:
            throw PrivilegedClientError.unexpectedReply
        }
    }

    /// Removes the agent; `forgetIdentity` also deletes the helper's key.
    public func removeLoginWindow(forgetIdentity: Bool) throws -> PrivilegedReply {
        let removed = try perform(.removeLoginWindow(forgetIdentity: forgetIdentity))
        switch removed {
        case .removed, .failed:
            return removed
        case .installed, .pong, .wakeForNetwork:
            throw PrivilegedClientError.unexpectedReply
        }
    }

    /// Turns "Wake for network access" on or off (plan 17 WK3).
    public func setWakeForNetwork(_ enabled: Bool) throws -> PrivilegedReply {
        let reply = try perform(.setWakeForNetwork(enabled: enabled))
        switch reply {
        case .wakeForNetwork, .failed:
            return reply
        case .installed, .removed, .pong:
            throw PrivilegedClientError.unexpectedReply
        }
    }

    /// Whether the daemon answers.
    public func ping() throws -> PrivilegedReply {
        try perform(.ping)
    }

    /// Sends one request and waits for its reply.
    public func perform(_ request: PrivilegedRequest) throws -> PrivilegedReply {
        let connection = NSXPCConnection(machServiceName: serviceName, options: .privileged)
        connection.remoteObjectInterface = NSXPCInterface(with: OynaPrivilegedService.self)
        let semaphore = DispatchSemaphore(value: 0)
        let lock = NSLock()
        var outcome: Result<PrivilegedReply, Error> = .failure(PrivilegedClientError.noReply)

        let proxy = connection.remoteObjectProxyWithErrorHandler { error in
            lock.lock()
            outcome = .failure(error)
            lock.unlock()
            semaphore.signal()
        } as? OynaPrivilegedService

        guard let proxy else { throw PrivilegedClientError.noProxy }
        do {
            let data = try request.encoded()
            proxy.perform(request: data) { reply, error in
                lock.lock()
                defer { lock.unlock() }
                if let error {
                    outcome = .failure(PrivilegedClientError.daemon(error))
                } else if let reply, let decoded = try? PrivilegedReply.decoded(from: reply) {
                    outcome = .success(decoded)
                } else {
                    outcome = .failure(PrivilegedClientError.unexpectedReply)
                }
                semaphore.signal()
            }
        } catch {
            connection.invalidate()
            throw error
        }
        connection.activate()
        let waited = semaphore.wait(timeout: .now() + timeout)
        connection.invalidate()
        guard waited == .success else { throw PrivilegedClientError.timedOut }
        lock.lock()
        defer { lock.unlock() }
        return try outcome.get()
    }
}

/// Why a privileged call failed.
public enum PrivilegedClientError: Error, CustomStringConvertible {
    case noProxy
    case noReply
    case timedOut
    case unexpectedReply
    case daemon(String)

    public var description: String {
        switch self {
        case .noProxy: return "could not create the privileged proxy"
        case .noReply: return "the privileged daemon did not reply"
        case .timedOut: return "the privileged daemon did not answer in time; approve it in Login Items"
        case .unexpectedReply: return "the privileged daemon answered something else"
        case .daemon(let message): return message
        }
    }
}
