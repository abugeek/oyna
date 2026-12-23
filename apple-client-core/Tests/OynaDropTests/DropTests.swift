import CoreGraphics
import Foundation
import ImageIO
import Metal
import OynaStreamCore
import UniformTypeIdentifiers
import XCTest
@testable import OynaDrop

final class DropTests: XCTestCase {
    /// A picture with a different colour in each corner.
    private func corners(_ width: Int, _ height: Int) -> CGImage {
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        let halves = CGSize(width: width / 2, height: height / 2)
        for (x, y, colour) in [(0, 1, CGColor(srgbRed: 1, green: 0, blue: 0, alpha: 1)), (1, 1, CGColor(srgbRed: 0, green: 1, blue: 0, alpha: 1)),
                               (0, 0, CGColor(srgbRed: 0, green: 0, blue: 1, alpha: 1)), (1, 0, CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 1))] {
            context.setFillColor(colour)
            context.fill(CGRect(origin: CGPoint(x: x * width / 2, y: y * height / 2), size: halves))
        }
        return context.makeImage()!
    }

    private func write(_ image: CGImage, _ type: UTType, to file: URL) {
        let target = CGImageDestinationCreateWithURL(file as CFURL, type.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(target, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(target))
    }

    func testAPhotoBecomesAGridAndASmallPreview() throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).png")
        defer { try? FileManager.default.removeItem(at: file) }
        write(corners(3000, 2000), .png, to: file)
        let picture = try XCTUnwrap(DropPicture(file: file))
        XCTAssertEqual(picture.image.width, 1600)
        XCTAssertLessThanOrEqual(picture.preview.count, 64 * 1024)
        XCTAssertEqual(DropPicture.load(picture.preview, side: 640)?.width, 640)
        // The top left is red and the bottom right white, so rows start at the top.
        XCTAssertEqual(picture.grid.count, 768)
        XCTAssertGreaterThan(picture.grid[0], 230)
        XCTAssertLessThan(picture.grid[1], 40)
        XCTAssertGreaterThan(picture.grid[767], 230)
        XCTAssertGreaterThan(picture.grid[766], 230)
        XCTAssertNotNil(DropPicture.image(fromGrid: picture.grid))
        XCTAssertNil(DropPicture.image(fromGrid: Data(count: 100)))
        write(corners(16, 16), .png, to: file)
        try Data("not a picture".utf8).write(to: file)
        XCTAssertNil(DropPicture(file: file))
    }

    /// Red stays red on the way to the screen, whatever order a file's own
    /// colours come in and whichever colour space they are in.
    func testAPhotoKeepsItsColours() throws {
        let shader = try XCTUnwrap(DropShader())
        let p3 = CGContext(data: nil, width: 64, height: 64, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.displayP3)!,
                           bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)!
        p3.draw(corners(64, 64), in: CGRect(x: 0, y: 0, width: 64, height: 64))
        for (name, type, image) in [("jpg", UTType.jpeg, corners(64, 64)), ("png", .png, corners(64, 64)), ("heic", .heic, corners(64, 64)),
                                    ("jpg", .jpeg, p3.makeImage()!), ("heic", .heic, p3.makeImage()!)] {
            let file = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).\(name)")
            defer { try? FileManager.default.removeItem(at: file) }
            write(image, type, to: file)
            let texture = try XCTUnwrap(shader.texture(XCTUnwrap(DropPicture.load(file, side: 64))))
            var pixel = [UInt8](repeating: 0, count: 4)
            func colour(_ x: Int, _ y: Int) -> [UInt8] {
                texture.getBytes(&pixel, bytesPerRow: 4, from: MTLRegionMake2D(x, y, 1, 1), mipmapLevel: 0)
                return texture.pixelFormat == .bgra8Unorm ? [pixel[2], pixel[1], pixel[0]] : Array(pixel[0..<3])
            }
            for (at, wanted) in [((16, 16), [255, 0, 0]), ((48, 16), [0, 255, 0]), ((16, 48), [0, 0, 255])] as [((Int, Int), [Int])] {
                let got = colour(at.0, at.1).map(Int.init)
                XCTAssertTrue(zip(got, wanted).allSatisfy { abs($0 - $1) < 30 }, "\(name) \(texture.pixelFormat.rawValue): \(got) for \(wanted)")
            }
        }
    }

    func testAnAddressIsReadOnlyWhenItIsWhole() {
        var four = sockaddr_in()
        four.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        four.sin_family = sa_family_t(AF_INET)
        four.sin_addr.s_addr = inet_addr("192.168.1.7")
        let whole = withUnsafeBytes(of: four) { Data($0) }
        var six = sockaddr_in6()
        six.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        six.sin6_family = sa_family_t(AF_INET6)
        six.sin6_addr = in6addr_loopback
        let other = withUnsafeBytes(of: six) { Data($0) }
        XCTAssertEqual(DropNearby.address([other, whole]), "192.168.1.7")
        XCTAssertEqual(DropNearby.address([other]), "::1")
        XCTAssertNil(DropNearby.address([whole.dropLast(), Data(), Data([1])]))
    }

    /// Draws both halves of the moment. With DROP_PICTURES set to a folder it
    /// keeps the pictures, to look at.
    func testBothSidesDrawTheMoment() throws {
        let shader = try XCTUnwrap(DropShader(), "the shader does not compile")
        let photo = try XCTUnwrap(shader.texture(demoPhoto()))
        let screen = try XCTUnwrap(shader.texture(demoScreen()))
        for side in [DropSide.sender, .receiver] {
            for (name, clear, width, height, unit) in [("phone", false, 430, 932, 410), ("mac", true, 1512, 982, 340)] as [(String, Bool, Int, Int, Float)] {
                let scene = DropScene(side: side, width: Float(width), height: Float(height), unit: unit, calm: false)
                scene.setAspect(aspect: 0.75)
                scene.setNear(near: true)
                let backdrop = clear ? shader.clear() : screen
                func shot(_ step: String, after seconds: Double) throws -> [UInt8] {
                    var frame = scene.frame(dt: 1 / 120)
                    for _ in 0..<Int(seconds * 120) { frame = scene.frame(dt: 1 / 120) }
                    let pixels = try render(frame.uniforms, shader, backdrop, photo, width * 2, height * 2)
                    save(pixels, width * 2, height * 2, "\(name)-\(side)-\(step)")
                    return pixels
                }
                _ = try shot("1-near", after: 0.45)
                _ = try shot("2-meet", after: 0.42)
                let together = try shot("3-together", after: 1.5)
                // The light is on the edge between the devices, and nowhere near the far one.
                let edge = side == .sender ? 4 : height * 2 - 5
                let far = side == .sender ? height * 2 - 5 : 4
                func brightest(_ row: Int) -> UInt8 {
                    (0..<width * 2).map { x in together[(row * width * 2 + x) * 4 + 1] }.max()!
                }
                XCTAssertGreaterThan(brightest(edge), 180)
                XCTAssertGreaterThan(Int(brightest(edge)), Int(brightest(far)) + 60)
                if side == .sender {
                    let at = scene.frame(dt: 0).uniforms
                    XCTAssertTrue(scene.touchDown(x: at[12], y: at[13], time: 0))
                    scene.touchMove(x: at[12] + 20, y: at[13] - unit * 0.55, time: 0.2)
                    _ = try shot("4-push", after: 0.5)
                    scene.send()
                    _ = try shot("5-send", after: 0.08)
                    _ = try shot("6-landed", after: 2)
                } else {
                    scene.peerMoved(movement: DropMovement(through: 0.45, offset: 0.05, speed: 1))
                    _ = try shot("4-push", after: 0.5)
                    scene.offered()
                    _ = try shot("5-fly", after: 0.12)
                    _ = try shot("6-land", after: 0.45)
                    scene.saved()
                    _ = try shot("7-saved", after: 2)
                }
            }
        }
    }

    private func render(_ uniforms: [Float], _ shader: DropShader, _ backdrop: MTLTexture?, _ photo: MTLTexture,
                        _ width: Int, _ height: Int) throws -> [UInt8] {
        let description = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: width, height: height, mipmapped: false)
        description.usage = [.renderTarget, .shaderRead]
        let target = try XCTUnwrap(shader.device.makeTexture(descriptor: description))
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        let commands = try XCTUnwrap(shader.queue.makeCommandBuffer())
        shader.draw(uniforms, backdrop: backdrop, photo: photo, with: try XCTUnwrap(commands.makeRenderCommandEncoder(descriptor: pass)))
        commands.commit()
        commands.waitUntilCompleted()
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        target.getBytes(&pixels, bytesPerRow: width * 4, from: MTLRegionMake2D(0, 0, width, height), mipmapLevel: 0)
        return pixels
    }

    private func save(_ pixels: [UInt8], _ width: Int, _ height: Int, _ name: String) {
        guard let folder = ProcessInfo.processInfo.environment["DROP_PICTURES"],
              let provider = CGDataProvider(data: Data(pixels) as CFData),
              let image = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                                  space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                  bitmapInfo: [.byteOrder32Little, CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue)],
                                  provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent) else { return }
        write(image, .png, to: URL(fileURLWithPath: folder).appendingPathComponent(name + ".png"))
    }

    /// A sunset over hills: soft shapes and one hard edge.
    private func demoPhoto() -> CGImage {
        let context = CGContext(data: nil, width: 900, height: 1200, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        let sky = CGGradient(colorsSpace: nil, colors: [CGColor(srgbRed: 0.98, green: 0.62, blue: 0.35, alpha: 1),
                                                        CGColor(srgbRed: 0.42, green: 0.32, blue: 0.62, alpha: 1)] as CFArray, locations: nil)!
        context.drawLinearGradient(sky, start: CGPoint(x: 0, y: 350), end: CGPoint(x: 0, y: 1200), options: .drawsBeforeStartLocation)
        context.setFillColor(CGColor(srgbRed: 1, green: 0.93, blue: 0.75, alpha: 1))
        context.fillEllipse(in: CGRect(x: 520, y: 560, width: 170, height: 170))
        for (y, shade) in [(420.0, 0.34), (300.0, 0.22), (170.0, 0.12)] {
            context.setFillColor(CGColor(srgbRed: shade * 0.7, green: shade, blue: shade * 1.1, alpha: 1))
            context.move(to: .zero)
            for x in stride(from: 0.0, through: 900, by: 10) { context.addLine(to: CGPoint(x: x, y: y + 60 * sin(x / 130 + y))) }
            context.addLine(to: CGPoint(x: 900, y: 0))
            context.fillPath()
        }
        return context.makeImage()!
    }

    /// Something like a list of cards.
    private func demoScreen() -> CGImage {
        let context = CGContext(data: nil, width: 860, height: 1864, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        context.setFillColor(CGColor(srgbRed: 0.95, green: 0.95, blue: 0.97, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 860, height: 1864))
        for row in 0..<5 {
            let box = CGRect(x: 40, y: 80 + row * 330, width: 780, height: 290)
            context.setFillColor(CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 1))
            context.addPath(CGPath(roundedRect: box, cornerWidth: 40, cornerHeight: 40, transform: nil))
            context.fillPath()
            context.setFillColor(CGColor(srgbRed: 0.1, green: 0.5, blue: 0.48, alpha: 1))
            context.fillEllipse(in: CGRect(x: 80, y: 180 + row * 330, width: 90, height: 90))
            context.setFillColor(CGColor(srgbRed: 0.2, green: 0.2, blue: 0.25, alpha: 1))
            context.fill(CGRect(x: 210, y: 230 + row * 330, width: 380, height: 26))
        }
        return context.makeImage()!
    }
}
