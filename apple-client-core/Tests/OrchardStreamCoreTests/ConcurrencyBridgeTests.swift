import Foundation
import Testing
@testable import OrchardStreamCore

// SWIFT-02: `DispatchQueue.main.sync` from the main thread deadlocks, and a
// semaphore bridge around an async API must keep the main run loop alive.

@Test @MainActor func mainThreadRunRunsInlineOnMain() {
    let onMain = MainThread.run { Thread.isMainThread }
    #expect(onMain)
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
    let value = try SyncBridge.await(timeout: 5) { Thread.isMainThread }
    #expect(value == false)
}

@Test @MainActor func syncBridgeKeepsTheMainRunLoopAliveForAMainHop() throws {
    // The body runs off the main actor and hops back with a main-queue sync.
    // Without the run-loop pump in the waiting path this deadlocks.
    let hopped = try SyncBridge.await(timeout: 5) {
        MainThread.run { Thread.isMainThread }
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
