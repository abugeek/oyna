import CoreTransferable
import ImageIO
import UIKit
import UniformTypeIdentifiers

/// What the system Paste button hands over: text, or a picture when what was
/// copied holds no text.
enum PastedItem: Transferable, Sendable {
    case text(String)
    case picture(Data)

    static var transferRepresentation: some TransferRepresentation {
        ProxyRepresentation(importing: { (text: String) in PastedItem.text(text) })
        DataRepresentation(importedContentType: .png) { PastedItem.picture($0) }
        DataRepresentation(importedContentType: .jpeg) { PastedItem.picture($0) }
        DataRepresentation(importedContentType: .image) { PastedItem.picture($0) }
    }
}

/// Pictures on the clipboard shared with the computer. A picture travels as one
/// PNG or JPEG file; the Rust core says which ones both sides accept.
enum ClipboardPicture {
    /// In the value of controls 23 and 31: this device takes pictures too.
    static let taken: UInt32 = 0x02
    /// Control 31 with sync on.
    static let syncOn: UInt32 = 0x01 | taken

    /// Longest side of a picture that has to be made again to send it.
    private static let longestSide = 4_096

    /// The file to send: a PNG as it is, anything else (HEIC, a photo turned on
    /// its side, a picture too big) made again, upright and without the place it
    /// was taken. Off the main actor, because that takes a moment.
    @concurrent
    static func fileToSend(_ data: Data) async -> Data? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        if CGImageSourceGetType(source) as String? == UTType.png.identifier,
           phoneClipboardPictureOk(picture: data) {
            return data
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: longestSide,
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        for quality in [0.9, 0.7, 0.5] {
            if let file = jpeg(image, quality: quality), phoneClipboardPictureOk(picture: file) { return file }
        }
        return nil
    }

    private static func jpeg(_ image: CGImage, quality: Double) -> Data? {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            data as CFMutableData, UTType.jpeg.identifier as CFString, 1, nil
        ) else { return nil }
        let options = [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary
        CGImageDestinationAddImage(destination, image, options)
        return CGImageDestinationFinalize(destination) ? data as Data : nil
    }

    /// Puts a picture that passed the check on the pasteboard as the file it is.
    @MainActor
    static func put(_ picture: Data, on pasteboard: UIPasteboard) {
        let isPNG = picture.starts(with: [0x89, 0x50, 0x4E, 0x47])
        pasteboard.setData(picture, forPasteboardType: (isPNG ? UTType.png : UTType.jpeg).identifier)
    }
}
