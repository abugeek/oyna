import Foundation
import OynaStreamCore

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
    ///
    /// An expired request is dropped here. Otherwise a request that timed out
    /// while no trusted device was connected would be replayed on every later
    /// session for the life of the process.
    func currentRequest() -> Data? {
        lock.lock()
        defer { lock.unlock() }
        guard let pending else { return nil }
        if isExpired(pending) {
            self.pending = nil
            return nil
        }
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
            let expired = pending.map(isExpired) ?? false
            lock.unlock()
            if done { return true }
            if expired { break }
            Thread.sleep(forTimeInterval: 0.2)
        } while Date() < deadline
        // Stop offering a request nobody answered, so it cannot leak into the
        // next trusted-device session.
        lock.lock()
        if let waiting = pending, waiting.count >= 80,
           waiting.subdata(in: 64..<80) == nonce {
            pending = nil
        }
        lock.unlock()
        return false
    }

    /// `expires_at` is the big-endian `u64` at offset 80 of the request.
    private func isExpired(_ request: Data) -> Bool {
        guard request.count >= 88 else { return true }
        let start = request.startIndex + 80
        let seconds = request[start..<start + 8].reduce(UInt64(0)) { ($0 << 8) | UInt64($1) }
        return Date().timeIntervalSince1970 >= Double(seconds)
    }

    private func nonce(of approval: Data) -> Data {
        approval.count >= 112 ? approval.subdata(in: 96..<112) : Data()
    }
}
