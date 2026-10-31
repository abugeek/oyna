import Foundation
import OrchardStreamCore

/// Delivers a headless host's approval requests to connected trusted sessions
/// and remembers which request a signed approval answered.
final class ApprovalRelay {
    private let core: CoreDevice
    private let lock = NSLock()
    private var pending: Data?
    private var answered = Set<Data>()
    private var sinks: [UUID: (Data) -> Void] = [:]

    init(core: CoreDevice) {
        self.core = core
    }

    /// The request a session should send as soon as it becomes trusted.
    func currentRequest() -> Data? {
        lock.lock()
        defer { lock.unlock() }
        return pending
    }

    /// Registers a writer for a trusted session; returns its handle.
    func register(_ sink: @escaping (Data) -> Void) -> UUID {
        let id = UUID()
        lock.lock()
        sinks[id] = sink
        lock.unlock()
        return id
    }

    func unregister(_ id: UUID) {
        lock.lock()
        sinks.removeValue(forKey: id)
        lock.unlock()
    }

    /// Creates a request and hands it to every trusted session now connected.
    func request(requesterKey: Data, name: String, platform: Platform) throws -> Data {
        let bytes = try core.core.requestApproval(
            requesterKey: requesterKey,
            requesterName: name,
            requesterPlatform: platform
        )
        lock.lock()
        pending = bytes
        let listeners = Array(sinks.values)
        lock.unlock()
        for sink in listeners {
            sink(bytes)
        }
        return bytes
    }

    /// Applies an approval that arrived on a trusted session.
    func submit(_ approval: Data) -> String {
        do {
            let event = try core.core.applyApproval(approval: approval)
            lock.lock()
            if approval.count >= 112 {
                answered.insert(approval.subdata(in: 96..<112))
            }
            if let waiting = pending, waiting.count >= 80,
               waiting.subdata(in: 64..<80) == nonce(of: approval) {
                pending = nil
            }
            lock.unlock()
            return "\(event)"
        } catch {
            return "refused: \(error)"
        }
    }

    /// Waits for a matching approval until the request expires.
    func wait(_ request: Data, timeout: TimeInterval) -> Bool {
        let nonce = request.count >= 80 ? request.subdata(in: 64..<80) : Data()
        let deadline = Date().addingTimeInterval(timeout)
        repeat {
            lock.lock()
            let done = answered.contains(nonce)
            lock.unlock()
            if done { return true }
            Thread.sleep(forTimeInterval: 0.2)
        } while Date() < deadline
        return false
    }

    private func nonce(of approval: Data) -> Data {
        approval.count >= 112 ? approval.subdata(in: 96..<112) : Data()
    }
}
