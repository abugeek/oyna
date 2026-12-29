import XCTest
@testable import OynaRender

final class FirstFrameTraceTests: XCTestCase {
    func testDiscardedDrawableAndRetryDoNotMoveTheStart() throws {
        let trace = FirstFrameTrace(start: 42)
        trace.mark(.open, at: 42.005)
        trace.mark(.stream, at: 42.015)
        trace.mark(.stream, at: 42.025)
        trace.mark(.video, at: 42.040)
        XCTAssertNil(trace.finish(.metal, at: 42.050))
        trace.mark(.decoded, at: 42.051)
        XCTAssertNil(trace.finish(.metal, at: 0))
        XCTAssertNil(trace.finish(.metal, at: 42.050))
        XCTAssertTrue(trace.pending)
        let line = try XCTUnwrap(trace.finish(.metal, at: 42.067))
        XCTAssertTrue(line.hasSuffix("origin=card endpoint=metal open_us=5000 stream_us=15000 video_us=40000 decoded_us=51000 first_us=67000"))
        XCTAssertFalse(trace.pending)
        XCTAssertNil(trace.finish(.metal, at: 42.080))
    }
}
