import CoreMedia
import CoreVideo
import XCTest
@testable import OynaHostKit

final class IdleFrameDumperTests: XCTestCase {
    private var directory: URL!

    override func setUpWithError() throws {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("idle-dumper-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: directory)
    }

    func testFilenameMatchesTheHarnessConvention() {
        XCTAssertEqual(IdleFrameDumper.filename(ptsSeconds: 12.345), "frame-12.345s.png")
        XCTAssertEqual(IdleFrameDumper.filename(ptsSeconds: 0), "frame-0.000s.png")
    }

    func testAFrameOnlyAfterAGapIsWritten() throws {
        let dumper = IdleFrameDumper(directory: directory, gapSeconds: 0.25)
        let first = try makeBuffer()
        let second = try makeBuffer()

        // First frame: nothing precedes it, so nothing to dump.
        dumper.note(first, pts: CMTime(value: 1000, timescale: 1000), now: 10.0)
        XCTAssertEqual(dumper.framesWritten, 0)

        // Steady cadence: still nothing, the screen never went still.
        dumper.note(second, pts: CMTime(value: 1016, timescale: 1000), now: 10.016)
        XCTAssertEqual(dumper.framesWritten, 0)

        // A 400 ms gap: the frame before it is the one the viewer settled on.
        dumper.note(try makeBuffer(), pts: CMTime(value: 1416, timescale: 1000), now: 10.416)
        XCTAssertEqual(dumper.framesWritten, 1)

        let written = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        XCTAssertEqual(written, ["frame-1.016s.png"])
    }

    func testSteadyCadenceNeverWrites() throws {
        let dumper = IdleFrameDumper(directory: directory, gapSeconds: 0.25)
        for index in 0..<60 {
            let now = 20.0 + Double(index) / 60.0
            dumper.note(try makeBuffer(), pts: CMTime(value: Int64(index * 16), timescale: 1000), now: now)
        }
        XCTAssertEqual(dumper.framesWritten, 0)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), [])
    }

    /// A 64x64 BGRA buffer is enough: the dumper only has to hand CoreImage a
    /// valid pixel buffer, and a small one keeps the test fast.
    private func makeBuffer() throws -> CVPixelBuffer {
        var buffer: CVPixelBuffer?
        let status = CVPixelBufferCreate(kCFAllocatorDefault, 64, 64,
                                         kCVPixelFormatType_32BGRA,
                                         [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary,
                                         &buffer)
        guard status == kCVReturnSuccess, let buffer else {
            throw XCTSkip("cannot allocate a pixel buffer on this machine")
        }
        return buffer
    }
}
