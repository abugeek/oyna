import Dispatch
import Foundation

/// Runs work on the main queue, or inline when the caller is already there.
///
/// `DispatchQueue.main.sync` traps when it is called from the main queue, so
/// every main-queue hop (pasteboard, display configuration, AppKit) goes
/// through here instead. Work that must stay on the main thread can then be
/// reached from the host's blocking worker threads without a crash.
public enum MainThread {
    public static func run<T>(_ body: () throws -> T) rethrows -> T {
        if Thread.isMainThread {
            return try body()
        }
        return try DispatchQueue.main.sync(execute: body)
    }
}

/// Bridges an `async` call into a caller that is still synchronous.
///
/// The host's network threads and startup path are blocking by design (socket
/// accept/read loops, an `NSApplication`-free CLI), while ScreenCaptureKit is
/// async. This runs the async work on a detached task and waits for it.
///
/// The caller must be a dedicated blocking thread, never a Swift concurrency
/// cooperative thread: blocking one of those can starve the pool that has to
/// run the awaited work. When the caller is the main thread, the wait pumps the
/// run loop so a continuation that hops back to main can still complete.
public enum SyncBridge {
    public struct TimedOut: Error {
        public init() {}
    }

    public static func await<T: Sendable>(
        timeout: TimeInterval,
        _ body: @escaping @Sendable () async throws -> T
    ) throws -> T {
        let box = ResultBox<T>()
        let semaphore = DispatchSemaphore(value: 0)
        Task.detached(priority: .userInitiated) {
            do {
                box.set(.success(try await body()))
            } catch {
                box.set(.failure(error))
            }
            semaphore.signal()
        }

        if Thread.isMainThread {
            let deadline = Date().addingTimeInterval(timeout)
            while box.get() == nil, Date() < deadline {
                RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.002))
                // A run loop with nothing to service returns immediately; sleep
                // briefly instead of spinning.
                Thread.sleep(forTimeInterval: 0.001)
            }
        } else if semaphore.wait(timeout: .now() + timeout) != .success {
            throw TimedOut()
        }

        guard let result = box.get() else { throw TimedOut() }
        return try result.get()
    }
}

/// `@unchecked Sendable` is safe here: NSLock serializes every access, and the
/// stored result is `Sendable`.
private final class ResultBox<T: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Result<T, Error>?

    func set(_ result: Result<T, Error>) {
        lock.lock()
        value = result
        lock.unlock()
    }

    func get() -> Result<T, Error>? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}
