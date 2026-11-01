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

/// Looks up one display by `CGDirectDisplayID` (a virtual display is not the
/// main display, so `syncMainDisplay` cannot find it).
public func syncDisplay(id: CGDirectDisplayID) throws -> SCDisplay {
    let semaphore = DispatchSemaphore(value: 0)
    let result = ResultBox<SCDisplay>()
    Task {
        do {
            guard let display = try await ScreenCapturer.availableDisplays()
                .first(where: { $0.displayID == id })
            else {
                throw HostError.capture("no display \(id) in SCShareableContent")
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

/// Applies a new capture size to a running stream from sync code. The caller
/// has already resized the display; this makes ScreenCaptureKit follow it.
public func syncUpdateCaptureSize(_ capturer: ScreenCapturer, width: Int, height: Int) throws {
    let semaphore = DispatchSemaphore(value: 0)
    let result = ResultBox<Void>()
    Task {
        do {
            try await capturer.updateSize(width: width, height: height)
            result.set(.success(()))
        } catch {
            result.set(.failure(error))
        }
        semaphore.signal()
    }
    guard semaphore.wait(timeout: .now() + 5) == .success, let finished = result.get() else {
        throw HostError.capture("capture resize did not complete")
    }
    try finished.get()
}
