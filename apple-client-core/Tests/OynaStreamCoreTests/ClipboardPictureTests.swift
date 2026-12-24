import CoreGraphics
import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers
@testable import OynaStreamCore

/// A picture file of the given type; `orientation` is what a phone's camera
/// writes when it was held upright.
private func picture(_ type: UTType, width: Int, height: Int, orientation: Int = 1) throws -> Data {
    let context = try #require(CGContext(
        data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    ))
    context.setFillColor(red: 0.8, green: 0.2, blue: 0.1, alpha: 1)
    context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    let image = try #require(context.makeImage())
    let data = NSMutableData()
    let destination = try #require(CGImageDestinationCreateWithData(
        data as CFMutableData, type.identifier as CFString, 1, nil
    ))
    CGImageDestinationAddImage(destination, image, [kCGImagePropertyOrientation: orientation] as CFDictionary)
    #expect(CGImageDestinationFinalize(destination))
    return data as Data
}

private func size(of file: Data) throws -> [Int] {
    let source = try #require(CGImageSourceCreateWithData(file as CFData, nil))
    let image = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
    return [image.width, image.height]
}

@Test func aPNGIsSentAsItIs() throws {
    let png = try picture(.png, width: 30, height: 20)
    #expect(ClipboardPicture.fileToSend(png) == png)
    #expect(ClipboardPicture.pasteboardType(for: png) == "public.png")
}

@Test func aPhotoOnItsSideIsSentUpright() throws {
    let photo = try picture(.jpeg, width: 30, height: 20, orientation: 6)
    let file = try #require(ClipboardPicture.fileToSend(photo))
    #expect(try size(of: file) == [20, 30])
    #expect(ClipboardPicture.pasteboardType(for: file) == "public.jpeg")
}

@Test func whatIsNoPictureIsNotSent() {
    #expect(ClipboardPicture.fileToSend(Data("words".utf8)) == nil)
    #expect(ClipboardPicture.fileToSend(Data()) == nil)
}

@Test func aPicturePacketIsTheFile() throws {
    let png = try picture(.png, width: 2, height: 2)
    let packet = OYN1Packet.clipboardPicture(png)
    #expect(packet.kind == 51)
    #expect(packet.payload == png)
}
