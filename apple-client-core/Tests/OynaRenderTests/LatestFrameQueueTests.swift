import Foundation
import XCTest
import os
@testable import OynaRender

final class LatestFrameQueueTests: XCTestCase {
    func testABusyDisplayDropsOldFramesAndStillDrawsTheLastOne() {
        final class Seen: @unchecked Sendable { var frames: [Int] = [] }
        let seen = Seen()
        let busy = DispatchSemaphore(value: 0)
        let started = expectation(description: "first frame reached the display")
        let last = expectation(description: "last frame drawn")
        let queue = LatestFrameQueue<Int> { frame in
            seen.frames.append(frame)
            if frame == 1 { started.fulfill(); busy.wait() }
            if frame == 5 { last.fulfill() }
        }
        queue.submit(1)
        wait(for: [started], timeout: 5)
        // The display is stuck on frame 1; none of these may wait for it.
        for frame in 2...5 { queue.submit(frame) }
        busy.signal()
        wait(for: [last], timeout: 5)
        XCTAssertEqual(seen.frames, [1, 5])
    }

    func testRetriesAreBounded() {
        let attempts = expectation(description: "one initial draw plus two retries")
        attempts.expectedFulfillmentCount = 3
        let queue = LatestFrameQueue<Int> { _, retry in
            attempts.fulfill()
            retry?()
        }
        queue.submit(1, retries: 2)
        wait(for: [attempts], timeout: 2)
    }

    func testLatePresentationCallbacksCannotReplayReplacedOrClearedFrames() {
        let first = expectation(description: "first submitted")
        let second = expectation(description: "second submitted")
        let stale = expectation(description: "no retry after replacement or reset")
        stale.isInverted = true
        let callback = OSAllocatedUnfairLock<LatestFrameQueue<Int>.Retry?>(initialState: nil)
        let queue = LatestFrameQueue<Int> { frame, retry in
            guard let retry else { stale.fulfill(); return }
            callback.withLock { $0 = retry }
            if frame == 1 { first.fulfill() } else { second.fulfill() }
        }
        queue.submit(1, retries: 1)
        wait(for: [first], timeout: 2)
        let replaced = callback.withLock { $0 }
        queue.submit(2, retries: 1)
        wait(for: [second], timeout: 2)
        replaced?()
        queue.clear()
        let cleared = callback.withLock { $0 }
        cleared?()
        wait(for: [stale], timeout: 0.1)
    }
}
