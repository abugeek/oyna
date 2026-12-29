import CoreText
import CoreVideo
import Foundation
import OynaStreamCore
import XCTest
@testable import OynaRender

final class PictureTextTests: XCTestCase {
    func testRecognitionFromDecodedSurfaceAndRelease() throws {
        var surface: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 820, 160, kCVPixelFormatType_32BGRA,
                                          nil, &surface), kCVReturnSuccess)
        let buffer = try XCTUnwrap(surface)
        CVPixelBufferLockBaseAddress(buffer, [])
        let context = try XCTUnwrap(CGContext(data: CVPixelBufferGetBaseAddress(buffer),
            width: 820, height: 160, bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue |
                CGImageAlphaInfo.premultipliedFirst.rawValue))
        context.setFillColor(gray: 1, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 820, height: 160))
        let font = CTFontCreateWithName("Helvetica" as CFString, 64, nil)
        let text = NSAttributedString(string: "ERROR 4276", attributes: [
            NSAttributedString.Key(kCTFontAttributeName as String): font
        ])
        context.textPosition = CGPoint(x: 40, y: 50)
        CTLineDraw(CTLineCreateWithAttributedString(text), context)
        CVPixelBufferUnlockBaseAddress(buffer, [])
        let snapshot = PictureSnapshot()
        snapshot.update(buffer)
        let frozen = try XCTUnwrap(snapshot.image())
        snapshot.update(nil)
        XCTAssertNil(snapshot.image())
        XCTAssertTrue(try PictureText.recognize(frozen).contains("4276"))
    }

    func testListenFramingRejectsLargePayloadBeforeBody() throws {
        var parser = OYN1Framer(maximumPayload: 8192)
        let request = OYN1Packet(kind: 51, payload: Data([1]))
        XCTAssertEqual(request.encoded, Data([79,89,78,49,51,0,0,0,0,0,0,0,0,0,0,1,1]))
        XCTAssertEqual(try parser.append(request.encoded.prefix(8)), [])
        XCTAssertEqual(try parser.append(request.encoded.dropFirst(8)), [request])
        let large = OYN1Packet(kind: 13, payload: Data(count: 8193))
        XCTAssertThrowsError(try parser.append(large.encoded.prefix(16)))
    }
}
