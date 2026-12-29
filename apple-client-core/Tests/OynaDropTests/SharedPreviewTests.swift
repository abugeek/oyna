@testable import OynaDrop
import XCTest

final class SharedPreviewTests: XCTestCase {
    func testOnlySuccessfullyDisplayedRevisionsAreReused() {
        let pixels = Data(repeating: 10, count: 640 * 360 * 4)
        var preview = SharedPreview()
        XCTAssertTrue(preview.needsFrame("first"))
        preview.update(pixels, revision: "first")
        XCTAssertNotNil(preview.image)
        XCTAssertFalse(preview.needsFrame("first"))
        XCTAssertTrue(preview.needsFrame("second"))
        XCTAssertTrue(preview.needsFrame(nil))
        preview.update(Data([1]), revision: "second")
        XCTAssertNil(preview.image)
        XCTAssertTrue(preview.needsFrame("second"))
        XCTAssertTrue(preview.needsFrame("first"))
        preview.update(pixels, revision: nil)
        XCTAssertTrue(preview.needsFrame(nil))
    }

    func testStillWindowDownloadsOneFrameAcrossTwentyPolls() {
        var preview = SharedPreview()
        var bytes = 0
        for _ in 0..<20 where preview.needsFrame("same") {
            let frame = Data(repeating: 0, count: 640 * 360 * 4)
            bytes += frame.count
            preview.update(frame, revision: "same")
        }
        XCTAssertEqual(bytes, 921_600)
    }
}
