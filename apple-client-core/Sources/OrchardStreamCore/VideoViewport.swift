import CoreGraphics
import Foundation

public struct VideoViewport: Sendable {
    public var scale: Double = 1
    public var pan: CGSize = .zero

    public init() {}

    public func unproject(_ point: CGPoint, bounds: CGSize) -> CGPoint {
        CGPoint(
            x: (point.x - bounds.width / 2 - pan.width) / scale + bounds.width / 2,
            y: (point.y - bounds.height / 2 - pan.height) / scale + bounds.height / 2)
    }

    public mutating func constrain(to bounds: CGSize) {
        scale = min(4, max(1, scale.isFinite ? scale : 1))
        let maxX = bounds.width * (scale - 1) / 2
        let maxY = bounds.height * (scale - 1) / 2
        pan.width = min(maxX, max(-maxX, pan.width))
        pan.height = min(maxY, max(-maxY, pan.height))
    }
}
