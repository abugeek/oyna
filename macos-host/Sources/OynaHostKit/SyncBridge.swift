import Foundation
import ScreenCaptureKit

/// Result shuttle for bridging an async ScreenCaptureKit call back to a
/// synchronous caller. The lock makes it safe to capture in a Task.
final class ResultBox<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Result<Value, Error>?

    func set(_ result: Result<Value, Error>) {
        lock.lock()
        value = result
        lock.unlock()
    }

    func get() -> Result<Value, Error>? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

/// Looks up the main display from a context that cannot await, e.g. the accept
/// loop deciding which display a new viewer gets.
public func syncMainDisplay() throws -> SCDisplay {
    let semaphore = DispatchSemaphore(value: 0)
    let result = ResultBox<SCDisplay>()
    Task {
        do {
            guard let display = try await ScreenCapturer.mainDisplay() else {
                throw HostError.capture("no displays found")
            }
            result.set(.success(display))
        } catch {
            result.set(.failure(error))
        }
        semaphore.signal()
    }
    semaphore.wait()
    guard let finished = result.get() else {
        throw HostError.capture("display lookup did not complete")
    }
    return try finished.get()
}
