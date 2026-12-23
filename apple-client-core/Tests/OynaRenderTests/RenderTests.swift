import CoreVideo
import Foundation
import Metal
import OynaStreamCore
import QuartzCore
import XCTest

@testable import OynaRender

/// Decodes a recorded clip and checks the picture that comes out.
///
/// This is the test the whole module exists to pass: it exercises the parameter
/// set parsing, the decompression session, the `420v` output request, the
/// texture cache and the YUV→RGB matrix in one go. A wrong matrix, a wrong plane
/// order or a missing IOSurface all show up as the wrong colour here.
final class RenderTests: XCTestCase {
    private static let width = 320
    private static let height = 240

    func testH264ClipDecodesToRed() throws {
        let (red, green, blue) = try render("red", extension: "h264", codec: .h264)
        assertColour(red: red, green: green, blue: blue, dominant: 0, name: "red")
    }

    func testHEVCClipDecodesToGreen() throws {
        let (red, green, blue) = try render("green", extension: "hevc", codec: .hevc)
        assertColour(red: red, green: green, blue: blue, dominant: 1, name: "green")
    }

    func testCountersCountEveryFrame() throws {
        let renderer = try OynaRenderer()
        renderer.configure(codec: .h264, width: Self.width, height: Self.height)
        let texture = try makeTarget(renderer.presenter.device)
        let units = try fixture("red", extension: "h264", codec: .h264)

        for unit in units {
            XCTAssertTrue(renderer.render(unit, to: texture))
        }

        let counters = renderer.counters
        XCTAssertEqual(counters.frames, UInt64(units.count))
        XCTAssertEqual(counters.keyframes, 1)
        XCTAssertEqual(counters.dropped, 0)
        XCTAssertGreaterThan(counters.decodeMilliseconds, 0)
        XCTAssertGreaterThan(counters.decodeP95Milliseconds, 0)
        // Offscreen rendering never reaches the compositor.
        XCTAssertEqual(counters.displayMilliseconds, 0)
    }

    /// A frame that arrives before any keyframe has no parameter sets, so it is
    /// dropped rather than guessed at.
    func testFrameBeforeKeyframeIsDropped() throws {
        let renderer = try OynaRenderer()
        renderer.configure(codec: .h264, width: Self.width, height: Self.height)
        let texture = try makeTarget(renderer.presenter.device)
        let units = try fixture("red", extension: "h264", codec: .h264)
        let interFrame = try XCTUnwrap(units.dropFirst().first)

        XCTAssertFalse(renderer.render(interFrame, to: texture))
        XCTAssertEqual(renderer.counters.dropped, 1)
        XCTAssertEqual(renderer.counters.frames, 0)
    }

    /// A phone turned on its side: the stream started tall and is now wide.
    func testTheLayerFollowsAPictureThatTurns() throws {
        let renderer = try OynaRenderer()
        let layer = CAMetalLayer()
        renderer.attach(to: layer)
        renderer.configure(codec: .h264, width: Self.height, height: Self.width)
        renderer.push(try fixture("red", extension: "h264", codec: .h264)[0])
        XCTAssertEqual(layer.drawableSize, CGSize(width: Self.width, height: Self.height))
    }

    /// Whoever shows the pictures hears of it, so a new key picture can be asked for.
    func testAnUndecodablePictureIsReported() throws {
        let renderer = try OynaRenderer()
        var reports = 0
        renderer.onUndecodable = { _ in reports += 1 }
        renderer.configure(codec: .h264, width: Self.width, height: Self.height)
        let whole = try fixture("red", extension: "h264", codec: .h264)[0]
        renderer.push(VideoAccessUnit(ptsMicroseconds: 0, isKeyframe: false, data: whole.data))
        XCTAssertEqual(reports, 1)
        renderer.push(whole)
        XCTAssertEqual(reports, 1)
        XCTAssertEqual(renderer.counters.frames, 1)
    }

    func testPercentileIsNearestRank() {
        XCTAssertEqual(RenderWindow.percentile([], 0.95), 0)
        XCTAssertEqual(RenderWindow.percentile([7], 0.95), 7)
        XCTAssertEqual(RenderWindow.percentile([1, 2, 3, 4], 0.95), 4)
        XCTAssertEqual(RenderWindow.percentile([4, 1, 3, 2], 0.5), 2)
    }

    func testWindowKeepsOnlyTheRecentSamples() {
        var window = RenderWindow()
        for index in 0..<(RenderWindow.capacity + 10) {
            window.record(decodeMilliseconds: Double(index), presentMilliseconds: 0)
        }
        // The first ten samples have fallen out, so the window holds 10...129
        // and its p95 is the 114th of those, not the last one.
        XCTAssertEqual(window.decodeP95, 123)
    }

    // MARK: - Helpers

    private func render(
        _ name: String,
        extension suffix: String,
        codec: VideoCodec
    ) throws -> (UInt8, UInt8, UInt8) {
        let renderer = try OynaRenderer()
        renderer.configure(codec: codec, width: Self.width, height: Self.height)
        let texture = try makeTarget(renderer.presenter.device)
        let units = try fixture(name, extension: suffix, codec: codec)

        for unit in units {
            XCTAssertTrue(renderer.render(unit, to: texture), "frame \(unit.ptsMicroseconds) failed")
        }
        XCTAssertEqual(renderer.counters.dropped, 0)
        return readCentre(texture, device: renderer.presenter.device)
    }

    private func fixture(
        _ name: String,
        extension suffix: String,
        codec: VideoCodec
    ) throws -> [VideoAccessUnit] {
        let url = try XCTUnwrap(
            Bundle.module.url(forResource: name, withExtension: suffix, subdirectory: "Fixtures"),
            "missing fixture \(name).\(suffix)"
        )
        let units = AccessUnits.split(try Data(contentsOf: url), codec: codec)
        XCTAssertEqual(units.count, 10, "fixture should hold ten frames")
        return units
    }

    private func makeTarget(_ device: MTLDevice) throws -> MTLTexture {
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm,
            width: Self.width,
            height: Self.height,
            mipmapped: false
        )
        descriptor.usage = [.renderTarget, .shaderRead]
        // Managed so `getBytes` can read the result back on Intel as well as
        // Apple Silicon.
        descriptor.storageMode = .managed
        return try XCTUnwrap(device.makeTexture(descriptor: descriptor))
    }

    private func readCentre(
        _ texture: MTLTexture,
        device: MTLDevice
    ) -> (UInt8, UInt8, UInt8) {
        // Managed textures need an explicit synchronise before the CPU can see
        // what the GPU wrote.
        if let queue = device.makeCommandQueue(),
           let buffer = queue.makeCommandBuffer(),
           let blit = buffer.makeBlitCommandEncoder() {
            blit.synchronize(resource: texture)
            blit.endEncoding()
            buffer.commit()
            buffer.waitUntilCompleted()
        }
        var pixel = [UInt8](repeating: 0, count: 4)
        texture.getBytes(
            &pixel,
            bytesPerRow: 4,
            from: MTLRegionMake2D(texture.width / 2, texture.height / 2, 1, 1),
            mipmapLevel: 0
        )
        // The target is BGRA.
        return (pixel[2], pixel[1], pixel[0])
    }

    private func assertColour(
        red: UInt8,
        green: UInt8,
        blue: UInt8,
        dominant: Int,
        name: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        let channels = [Int(red), Int(green), Int(blue)]
        XCTAssertGreaterThan(
            channels[dominant], 200,
            "\(name) channel was \(channels[dominant]) in \(channels)",
            file: file,
            line: line
        )
        for (index, value) in channels.enumerated() where index != dominant {
            XCTAssertLessThan(
                value, 60,
                "\(name) should have no channel \(index), got \(channels)",
                file: file,
                line: line
            )
        }
    }
}
