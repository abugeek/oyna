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
    static let oynaObsidian = Color(uiColor: .systemBackground)
    static let oynaSurface = Color(uiColor: .secondarySystemBackground)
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
