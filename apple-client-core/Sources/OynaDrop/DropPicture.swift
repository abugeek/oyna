import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// The photo as Drop shows it: on this screen, and early on the other one.
struct DropPicture: Sendable {
    let image: CGImage
    /// 16×16 RGB, row by row.
    let grid: Data
    /// At most 64 KiB.
    let preview: Data

    static let gridSide = 16
    private static let previewLimit = 64 * 1024

    init?(file: URL) {
        guard let image = Self.load(file, side: 1600), let grid = Self.grid(of: image),
              let preview = Self.jpeg(of: image) else { return nil }
        self.image = image
        self.grid = grid
        self.preview = preview
    }

    /// Reads no more pixels than are shown, whatever the file claims to be.
    static func load(_ file: URL, side: Int) -> CGImage? {
        CGImageSourceCreateWithURL(file as CFURL, nil).flatMap { shrink($0, side) }
    }

    static func load(_ data: Data, side: Int) -> CGImage? {
        CGImageSourceCreateWithData(data as CFData, nil).flatMap { shrink($0, side) }
    }

    private static func shrink(_ source: CGImageSource, _ side: Int) -> CGImage? {
        CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: side,
        ] as CFDictionary)
    }

    static func image(fromGrid grid: Data) -> CGImage? {
        guard grid.count == gridSide * gridSide * 3, let provider = CGDataProvider(data: grid as CFData) else { return nil }
        return CGImage(width: gridSide, height: gridSide, bitsPerComponent: 8, bitsPerPixel: 24,
                       bytesPerRow: gridSide * 3, space: CGColorSpaceCreateDeviceRGB(),
                       bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.none.rawValue),
                       provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }

    private static func grid(of image: CGImage) -> Data? {
        // Half size first: a jump straight to 16 pixels would skip most of them.
        var small = image
        while min(small.width, small.height) > gridSide * 4 {
            guard let next = draw(small, small.width / 2, small.height / 2)?.makeImage() else { return nil }
            small = next
        }
        guard let context = draw(small, gridSide, gridSide), let pixels = context.data else { return nil }
        let bytes = UnsafeRawBufferPointer(start: pixels, count: context.bytesPerRow * gridSide)
        var grid = Data(capacity: gridSide * gridSide * 3)
        for row in 0..<gridSide {
            for column in 0..<gridSide {
                let at = row * context.bytesPerRow + column * 4
                grid.append(contentsOf: bytes[at..<at + 3])
            }
        }
        return grid
    }

    /// The image in sRGB, red first, at this size.
    static func draw(_ image: CGImage, _ width: Int, _ height: Int) -> CGContext? {
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                                bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
        context?.interpolationQuality = .medium
        context?.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return context
    }

    private static func jpeg(of image: CGImage) -> Data? {
        for (side, quality) in [(640, 0.75), (640, 0.5), (480, 0.5), (320, 0.4)] {
            let scale = min(1, Double(side) / Double(max(image.width, image.height)))
            let width = max(1, Int(Double(image.width) * scale)), height = max(1, Int(Double(image.height) * scale))
            let data = NSMutableData()
            guard let small = draw(image, width, height)?.makeImage(),
                  let target = CGImageDestinationCreateWithData(data, UTType.jpeg.identifier as CFString, 1, nil)
            else { return nil }
            CGImageDestinationAddImage(target, small, [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary)
            if CGImageDestinationFinalize(target), data.length <= previewLimit { return data as Data }
        }
        return nil
    }
}
