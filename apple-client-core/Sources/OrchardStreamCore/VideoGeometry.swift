import Foundation
import CoreGraphics

public enum VideoGeometry {
    public static func hostPoint(x: UInt16, y: UInt16, frameSize: CGSize, displayBounds: CGRect) -> CGPoint {
        CGPoint(x: displayBounds.minX + CGFloat(x) * displayBounds.width / max(1, frameSize.width),
                y: displayBounds.minY + CGFloat(y) * displayBounds.height / max(1, frameSize.height))
    }
    public static func contentRect(in bounds: CGSize, width: UInt16, height: UInt16) -> CGRect {
        guard width > 0, height > 0, bounds.width > 0, bounds.height > 0 else { return .zero }
        let scale = min(bounds.width / Double(width), bounds.height / Double(height))
        let size = CGSize(width: Double(width) * scale, height: Double(height) * scale)
        return CGRect(x: (bounds.width - size.width) / 2, y: (bounds.height - size.height) / 2,
                      width: size.width, height: size.height)
    }

    public static func remotePoint(_ point: CGPoint, in bounds: CGSize, width: UInt16,
                                   height: UInt16, clamp: Bool = false) -> (UInt16, UInt16)? {
        remotePoint(point, in: bounds, width: width, height: height,
                    inputWidth: width, inputHeight: height, clamp: clamp)
    }

    /// Maps a view point into the host's input space. The visible content rect
    /// follows the encoded video aspect; the resulting coordinates use the
    /// separate input dimensions because a 720p stream of a 4K desktop still
    /// expects desktop-point (or full-video-pixel) pointer coordinates.
    public static func remotePoint(_ point: CGPoint, in bounds: CGSize, width: UInt16,
                                   height: UInt16, inputWidth: UInt16, inputHeight: UInt16,
                                   clamp: Bool = false) -> (UInt16, UInt16)? {
        let rect = contentRect(in: bounds, width: width, height: height)
        guard rect.width > 0, rect.height > 0, inputWidth > 0, inputHeight > 0,
              clamp || (point.x >= rect.minX && point.x <= rect.maxX && point.y >= rect.minY && point.y <= rect.maxY)
        else { return nil }
        return (UInt16(min(Double(inputWidth - 1), max(0, (point.x - rect.minX) / rect.width * Double(inputWidth)))),
                UInt16(min(Double(inputHeight - 1), max(0, (point.y - rect.minY) / rect.height * Double(inputHeight)))))
    }
}
