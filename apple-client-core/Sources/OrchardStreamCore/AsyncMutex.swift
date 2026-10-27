import Foundation

/// An async mutex: one holder at a time, waiters wake in order.
///
/// The host's pairing state (PIN attempts, enrolled tokens) has a single writer,
/// and pairing is rare and user-driven, so serializing whole handshakes is the
/// simplest correct choice. Blocking is async: no thread is parked.
public final class AsyncMutex: @unchecked Sendable {
    private let lock = NSLock()
    private var held = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    public init() {}

    public func lock() async {
        lock.lock()
        if !held {
            held = true
            lock.unlock()
            return
        }
        await withCheckedContinuation { continuation in
            waiters.append(continuation)
            lock.unlock()
        }
    }

    public func unlock() {
        lock.lock()
        if !waiters.isEmpty {
            let next = waiters.removeFirst()
            lock.unlock()
            next.resume()
        } else {
            held = false
            lock.unlock()
        }
    }
}
