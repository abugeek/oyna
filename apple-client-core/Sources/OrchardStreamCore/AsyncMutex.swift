import Foundation
import os

/// An async mutex: one holder at a time, waiters wake in order.
///
/// The host's pairing state (PIN attempts, enrolled tokens) has a single writer,
/// and pairing is rare and user-driven, so serializing whole handshakes is the
/// simplest correct choice. Waiting is async: no thread is parked.
///
/// `OSAllocatedUnfairLock` is the lock the SDK allows in async contexts; the
/// critical sections here contain no suspension point.
public final class AsyncMutex: @unchecked Sendable {
    private struct WaiterState: Sendable {
        var held = false
        var waiters: [CheckedContinuation<Void, Never>] = []
    }

    private let state = OSAllocatedUnfairLock(initialState: WaiterState())

    public init() {}

    public func lock() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            state.withLock { waiter in
                if waiter.held {
                    waiter.waiters.append(continuation)
                } else {
                    waiter.held = true
                    continuation.resume()
                }
            }
        }
    }

    public func unlock() {
        let next = state.withLock { waiter -> CheckedContinuation<Void, Never>? in
            if !waiter.waiters.isEmpty {
                return waiter.waiters.removeFirst()
            }
            waiter.held = false
            return nil
        }
        next?.resume()
    }
}
