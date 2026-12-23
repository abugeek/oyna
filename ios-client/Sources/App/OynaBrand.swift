import SwiftUI
import UIKit

public extension Color {
    /// Firuza turquoise (assets/brand/oyna/GUIDELINES.md): #0E7872 in light
    /// mode, #55C6BE in dark mode.
    static let oynaAccent = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0x55 / 255.0, green: 0xC6 / 255.0, blue: 0xBE / 255.0, alpha: 1)
            : UIColor(red: 0x0E / 255.0, green: 0x78 / 255.0, blue: 0x72 / 255.0, alpha: 1)
    })
    static let oynaEmerald = oynaAccent
    static let oynaMint = oynaAccent
    static let oynaCyan = oynaAccent
    /// Night (#0C141D, the brand's dark canvas) in both modes: a session is
    /// dark from the first moment, so the picture never cuts from white to black.
    static let oynaObsidian = Color(red: 0x0C / 255.0, green: 0x14 / 255.0, blue: 0x1D / 255.0)
    static let oynaSurface = Color(uiColor: .secondarySystemBackground)
}
/// Corner radii shared with every Oyna app (assets/brand/oyna/tokens/oyna-ui.tokens.json).
public enum OynaRadius {
    /// Device cards and the pairing code panel.
    public static let card: CGFloat = 20
    /// Panels, banners and grouped rows inside a card or sheet.
    public static let panel: CGFloat = 12
}

/// Oyna "Twin Shutters" mark, small-size cut (assets/brand/oyna/oyna-symbol-small.svg):
/// two mirror-image halves of a square window frame, each holding half of a centre O.
/// Drawn in a 256-unit square with a 16-unit inset on every side.
public struct OynaMarkShape: Shape {
    public func path(in rect: CGRect) -> Path {
        let unit = min(rect.width, rect.height) / 288
        let origin = CGPoint(x: rect.midX - 128 * unit, y: rect.midY - 128 * unit)
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: origin.x + x * unit, y: origin.y + y * unit)
        }
        var path = Path()
        let leftHalf: [(CGFloat, CGFloat)] = [(0, 0), (112, 0), (112, 48), (48, 48), (48, 208), (112, 208), (112, 256), (0, 256)]
        for mirrored in [false, true] {
            path.addLines(leftHalf.map { mirrored ? p(256 - $0.0, $0.1) : p($0.0, $0.1) })
            path.closeSubpath()
        }
        // Each half of the O is the part of a 48-unit circle beyond the 32-unit seam.
        let centre = p(128, 128)
        let radius = 48 * unit
        let edge = Angle.radians(acos(16.0 / 48.0)) // 70.53 degrees from horizontal
        path.move(to: p(112, 82.75))
        path.addLine(to: p(112, 173.25))
        path.addArc(center: centre, radius: radius, startAngle: .degrees(180) - edge, endAngle: .degrees(180) + edge, clockwise: false)
        path.closeSubpath()
        path.move(to: p(144, 173.25))
        path.addLine(to: p(144, 82.75))
        path.addArc(center: centre, radius: radius, startAngle: -edge, endAngle: edge, clockwise: false)
        path.closeSubpath()
        return path
    }
}
public struct OynaMarkView: View {
    public var size: CGFloat = 36
    public init(size: CGFloat = 36) { self.size = size }
    public var body: some View {
        OynaMarkShape().fill(Color.oynaAccent).frame(width: size, height: size).accessibilityHidden(true)
    }
}
public struct OynaLogoView: View {
    public var size: CGFloat = 32
    public var showSubtitle: Bool = false
    public init(size: CGFloat = 32, showSubtitle: Bool = false) { self.size = size; self.showSubtitle = showSubtitle }
    public var body: some View {
        HStack(spacing: 12) {
            OynaMarkView(size: size)
            Text("Oyna").font(.title2.weight(.semibold)).foregroundStyle(.primary)
        }.accessibilityElement(children: .combine)
    }
}

/// The three brand springs. Reduce Motion turns them into short crossfades.
enum OynaMotion {
    static let snap = Animation.spring(response: 0.22, dampingFraction: 0.9)
    static let glide = Animation.spring(response: 0.38, dampingFraction: 0.86)
    static let bloom = Animation.spring(response: 0.55, dampingFraction: 0.68)
    static let reduced = Animation.easeInOut(duration: 0.15)

    static func pick(_ animation: Animation, reduceMotion: Bool) -> Animation {
        reduceMotion ? reduced : animation
    }
}

/// The four-slot emblem drawn as shapes in the design colours, so both screens
/// show the same picture by construction (docs/design/emblem.md). The geometry
/// matches the Mac and Windows emblem views.
struct EmblemShapesView: View {
    let shapes: [UInt8]
    let colors: [UInt8]
    var slot: CGFloat = 44

    var body: some View {
        HStack(spacing: slot * 10 / 44) {
            ForEach(0..<min(4, shapes.count), id: \.self) { index in
                EmblemSlotShape(shape: Int(shapes[index]) & 7)
                    .fill(Self.color(index < colors.count ? Int(colors[index]) & 7 : 0))
                    .frame(width: slot, height: slot)
            }
        }
        .accessibilityElement()
        .accessibilityLabel(String(localized: "Emblem"))
        .accessibilityValue(spoken)
    }

    private var spoken: String {
        let shapeNames = ["circle", "square", "triangle", "diamond", "pentagon", "hexagon", "star", "plus"]
        let colorNames = ["orange", "yellow", "green", "cyan", "blue", "violet", "pink", "red"]
        return (0..<min(4, shapes.count)).map { index in
            let color = index < colors.count ? colorNames[Int(colors[index]) & 7] : ""
            return "\(color) \(shapeNames[Int(shapes[index]) & 7])"
        }.joined(separator: ", ")
    }

    static func color(_ index: Int) -> Color {
        let hex: [UInt32] = [0xf97316, 0xeab308, 0x22c55e, 0x06b6d4, 0x3b82f6, 0xa855f7, 0xec4899, 0xef4444]
        let value = hex[index & 7]
        return Color(red: Double((value >> 16) & 0xff) / 255,
                     green: Double((value >> 8) & 0xff) / 255,
                     blue: Double(value & 0xff) / 255)
    }
}

/// One emblem shape in a 24×24 design box.
struct EmblemSlotShape: Shape {
    let shape: Int

    func path(in rect: CGRect) -> Path {
        let scale = min(rect.width, rect.height) / 24
        func at(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: rect.minX + x * scale, y: rect.minY + y * scale)
        }
        func poly(_ points: [(CGFloat, CGFloat)]) -> Path {
            var path = Path()
            path.addLines(points.map { at($0.0, $0.1) })
            path.closeSubpath()
            return path
        }
        switch shape & 7 {
        case 0: return Path(ellipseIn: CGRect(origin: at(3, 3), size: CGSize(width: 18 * scale, height: 18 * scale)))
        case 1: return poly([(4, 4), (20, 4), (20, 20), (4, 20)])
        case 2: return poly([(12, 3), (22, 20), (2, 20)])
        case 3: return poly([(12, 2), (22, 12), (12, 22), (2, 12)])
        case 4: return poly([(12, 2), (22, 9.5), (18, 21), (6, 21), (2, 9.5)])
        case 5: return poly([(7, 3), (17, 3), (22, 12), (17, 21), (7, 21), (2, 12)])
        case 6: return poly([(12, 2), (15, 8.5), (22, 9.3), (16.7, 14.1), (18.2, 21.1),
                             (12, 17.5), (5.8, 21), (7.3, 14), (2, 9.3), (9, 8.5)])
        default: return poly([(9, 2), (15, 2), (15, 9), (22, 9), (22, 15), (15, 15),
                              (15, 22), (9, 22), (9, 15), (2, 15), (2, 9), (9, 9)])
        }
    }
}

/// The developer toggle (N6): tap the version five times in Settings → About.
enum DeveloperMode {
    static var isOn: Bool {
        get { UserDefaults.standard.bool(forKey: "developerMode") || ProcessInfo.processInfo.arguments.contains("--diagnostics") }
        set { UserDefaults.standard.set(newValue, forKey: "developerMode") }
    }
}
