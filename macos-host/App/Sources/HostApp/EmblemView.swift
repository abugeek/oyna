import AppKit
import OynaHostKit

/// The four-slot emblem, drawn as shapes in the design colours.
///
/// Plan 15 AX4 and `docs/design/emblem.md`: the emblem is a *visual* check, so
/// two screens showing the same seed must draw the same picture. The Unicode
/// stand-ins (●■▲◆⬟⬢★✚) failed that in three ways: macOS drew them black
/// instead of in the design colours, several are missing from the fonts on
/// other platforms (the phone fell back to a different picture for the same
/// index), and some fallbacks are not even the same shape. The geometry below
/// is transcribed from the desktop component's SVG paths
/// (`ui/src/components/DevicePairingModal.tsx`), so Mac, Windows and web now
/// agree by construction rather than by font luck.
final class EmblemView: NSView {
    /// Design colours, index 0..7, from `docs/design/emblem.md`.
    private static let slotColors: [NSColor] = [
        NSColor(srgbRed: 0xf9 / 255, green: 0x73 / 255, blue: 0x16 / 255, alpha: 1), // orange
        NSColor(srgbRed: 0xea / 255, green: 0xb3 / 255, blue: 0x08 / 255, alpha: 1), // yellow
        NSColor(srgbRed: 0x22 / 255, green: 0xc5 / 255, blue: 0x5e / 255, alpha: 1), // green
        NSColor(srgbRed: 0x06 / 255, green: 0xb6 / 255, blue: 0xd4 / 255, alpha: 1), // cyan
        NSColor(srgbRed: 0x3b / 255, green: 0x82 / 255, blue: 0xf6 / 255, alpha: 1), // blue
        NSColor(srgbRed: 0xa8 / 255, green: 0x55 / 255, blue: 0xf7 / 255, alpha: 1), // violet
        NSColor(srgbRed: 0xec / 255, green: 0x48 / 255, blue: 0x99 / 255, alpha: 1), // pink
        NSColor(srgbRed: 0xef / 255, green: 0x44 / 255, blue: 0x44 / 255, alpha: 1), // red
    ]

    private let shapes: [UInt8]
    private let colors: [UInt8]

    /// 44 pt slots with 10 pt gaps, matching the desktop component.
    static let slot: CGFloat = 44
    static let gap: CGFloat = 10

    init(shapes: [UInt8], colors: [UInt8]) {
        self.shapes = shapes
        self.colors = colors
        let width = 4 * Self.slot + 3 * Self.gap
        super.init(frame: NSRect(x: 0, y: 0, width: width, height: Self.slot))
        setAccessibilityElement(true)
        setAccessibilityRole(.image)
        setAccessibilityLabel(L("emblem.label", "Emblem"))
        setAccessibilityValue(EmblemSpeech.spokenEmblem(shapes: shapes, colors: colors))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used from a nib") }

    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        for index in 0..<min(4, shapes.count) {
            let shape = Int(shapes[index]) & 7
            let colorIndex = index < colors.count ? Int(colors[index]) & 7 : 0
            let origin = CGFloat(index) * (Self.slot + Self.gap)
            let frame = NSRect(x: origin, y: 0, width: Self.slot, height: Self.slot)
            Self.slotColors[colorIndex].setFill()
            Self.path(for: shape, in: frame).fill()
        }
    }

    /// One shape in a 24×24 design box, scaled into `frame`.
    static func path(for shape: Int, in frame: NSRect) -> NSBezierPath {
        let scale = min(frame.width, frame.height) / 24
        func at(_ x: CGFloat, _ y: CGFloat) -> NSPoint {
            NSPoint(x: frame.minX + x * scale, y: frame.minY + y * scale)
        }
        func poly(_ points: [(CGFloat, CGFloat)]) -> NSBezierPath {
            let path = NSBezierPath()
            guard let first = points.first else { return path }
            path.move(to: at(first.0, first.1))
            for point in points.dropFirst() { path.line(to: at(point.0, point.1)) }
            path.close()
            return path
        }

        switch shape & 7 {
        case 0:  // circle: centre 12,12 r 9
            return NSBezierPath(ovalIn: NSRect(x: at(3, 3).x, y: at(3, 3).y,
                                               width: 18 * scale, height: 18 * scale))
        case 1:  // square
            return poly([(4, 4), (20, 4), (20, 20), (4, 20)])
        case 2:  // triangle
            return poly([(12, 3), (22, 20), (2, 20)])
        case 3:  // diamond
            return poly([(12, 2), (22, 12), (12, 22), (2, 12)])
        case 4:  // pentagon
            return poly([(12, 2), (22, 9.5), (18, 21), (6, 21), (2, 9.5)])
        case 5:  // hexagon
            return poly([(7, 3), (17, 3), (22, 12), (17, 21), (7, 21), (2, 12)])
        case 6:  // star
            return poly([(12, 2), (15, 8.5), (22, 9.3), (16.7, 14.1), (18.2, 21.1),
                         (12, 17.5), (5.8, 21), (7.3, 14), (2, 9.3), (9, 8.5)])
        default:  // plus
            return poly([(9, 2), (15, 2), (15, 9), (22, 9), (22, 15), (15, 15),
                         (15, 22), (9, 22), (9, 15), (2, 15), (2, 9), (9, 9)])
        }
    }
}
