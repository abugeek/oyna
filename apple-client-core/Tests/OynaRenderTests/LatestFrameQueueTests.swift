import Foundation
import XCTest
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
}
