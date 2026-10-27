import Foundation
import Testing
@testable import OrchardStreamCore

// SWIFT-02: `DispatchQueue.main.sync` from the main thread deadlocks, and a
// semaphore bridge around an async API must keep the main run loop alive.

/// `Thread.isMainThread` is unavailable from an async context, which the bridge
/// bodies are; this asks the same question portably.
private func onMainThread() -> Bool { pthread_main_np() != 0 }

@Test @MainActor func mainThreadRunRunsInlineOnMain() {
    let inline = MainThread.run { onMainThread() }
    #expect(inline)
    #expect(MainThread.run { 42 } == 42)
}

@Test @MainActor func mainThreadRunPropagatesErrors() {
    struct Boom: Error {}
    #expect(throws: Boom.self) { try MainThread.run { throw Boom() } }
}

@Test @MainActor func syncBridgeReturnsTheValue() throws {
    let value = try SyncBridge.await(timeout: 5) { 21 * 2 }
    #expect(value == 42)
}

@Test func syncBridgeAwaitsFromABlockingThread() throws {
    let value = try SyncBridge.await(timeout: 5) { onMainThread() }
    #expect(value == false)
}

@Test @MainActor func syncBridgeKeepsTheMainRunLoopAliveForAMainHop() throws {
    // The body runs off the main actor and hops back with a main-queue sync.
    // Without the run-loop pump in the waiting path this deadlocks.
    let hopped = try SyncBridge.await(timeout: 5) {
        MainThread.run { onMainThread() }
    }
    #expect(hopped)
}

@Test func syncBridgePropagatesErrors() {
    struct Boom: Error {}
    #expect(throws: Boom.self) {
        try SyncBridge.await(timeout: 5) { () throws -> Int in throw Boom() }
    }
}

@Test @MainActor func syncBridgeTimesOut() {
    #expect(throws: SyncBridge.TimedOut.self) {
        try SyncBridge.await(timeout: 0.2) {
            try await Task.sleep(nanoseconds: 3_000_000_000)
            return 0
        }
    }
}
