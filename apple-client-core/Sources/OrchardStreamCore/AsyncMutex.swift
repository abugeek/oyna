import Darwin
import Foundation

/// An async mutex: one holder at a time, waiters wake in order.
///
/// The host's pairing state (PIN attempts, enrolled tokens) has a single writer,
/// and pairing is rare and user-driven, so serializing whole handshakes is the
/// simplest correct choice. Waiting is async: no thread is parked.
///
/// `pthread_mutex_t` rather than `NSLock` because Foundation marks
/// `lock`/`unlock` unavailable in async contexts, even when the critical section
/// contains no suspension point.
public final class AsyncMutex: @unchecked Sendable {
    private var mutex = pthread_mutex_t()
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var held = false

    public init() {
        pthread_mutex_init(&mutex, nil)
    }

    deinit {
        pthread_mutex_destroy(&mutex)
    }

    public func lock() async {
        pthread_mutex_lock(&mutex)
        if !held {
            held = true
            pthread_mutex_unlock(&mutex)
            return
        }
        await withCheckedContinuation { continuation in
            waiters.append(continuation)
            pthread_mutex_unlock(&mutex)
        }
    }

    public func unlock() {
        pthread_mutex_lock(&mutex)
        if !waiters.isEmpty {
            let next = waiters.removeFirst()
            pthread_mutex_unlock(&mutex)
            next.resume()
        } else {
            held = false
            pthread_mutex_unlock(&mutex)
        }
    }
}
