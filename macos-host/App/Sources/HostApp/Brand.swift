import AppKit
import SwiftUI

/// Brand pieces shared by every Mac surface: the Firuza accent, the Twin
/// Shutters mark, the three brand springs and a glass helper that falls back
/// to a material before macOS 26 (docs/design/native-experience.md §6).
extension Color {
    /// Firuza turquoise: #0E7872 in light mode, #55C6BE in dark mode.
    static let oynaAccent = Color(nsColor: .oynaAccent)
}

extension NSColor {
    static let oynaAccent = NSColor(name: "oynaAccent") { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(srgbRed: 0x55 / 255, green: 0xC6 / 255, blue: 0xBE / 255, alpha: 1)
            : NSColor(srgbRed: 0x0E / 255, green: 0x78 / 255, blue: 0x72 / 255, alpha: 1)
    }
}

/// The Twin Shutters mark, small-size cut (assets/brand/oyna/oyna-symbol-small.svg):
/// two mirror-image halves of a square frame, each holding half of a centre O.
struct OynaMarkShape: Shape {
    func path(in rect: CGRect) -> Path {
        let unit = min(rect.width, rect.height) / 288
        let origin = CGPoint(x: rect.midX - 128 * unit, y: rect.midY - 128 * unit)
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: origin.x + x * unit, y: origin.y + y * unit)
        }
        var path = Path()
        let leftHalf: [(CGFloat, CGFloat)] = [
            (0, 0), (112, 0), (112, 48), (48, 48), (48, 208), (112, 208), (112, 256), (0, 256),
        ]
        for mirrored in [false, true] {
            path.addLines(leftHalf.map { mirrored ? p(256 - $0.0, $0.1) : p($0.0, $0.1) })
            path.closeSubpath()
        }
        let centre = p(128, 128)
        let radius = 48 * unit
        let edge = Angle.radians(acos(16.0 / 48.0))
        path.move(to: p(112, 82.75))
        path.addLine(to: p(112, 173.25))
        path.addArc(center: centre, radius: radius,
                    startAngle: .degrees(180) - edge, endAngle: .degrees(180) + edge, clockwise: false)
        path.closeSubpath()
        path.move(to: p(144, 173.25))
        path.addLine(to: p(144, 82.75))
        path.addArc(center: centre, radius: radius, startAngle: -edge, endAngle: edge, clockwise: false)
        path.closeSubpath()
        return path
    }
}

struct OynaMark: View {
    var size: CGFloat = 28
    var color: Color = .oynaAccent

    var body: some View {
        OynaMarkShape()
            .fill(color)
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// Corner radii shared with every Oyna app (assets/brand/oyna/tokens/oyna-ui.tokens.json).
enum OynaRadius {
    /// Device cards and the pairing code panel.
    static let card: CGFloat = 20
    /// Panels inside a card or a sheet, banners.
    static let panel: CGFloat = 12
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

extension View {
    /// Liquid Glass on macOS 26 and later; a regular material before that.
    @ViewBuilder
    func oynaGlass<S: Shape>(in shape: S, interactive: Bool = false) -> some View {
        if #available(macOS 26.0, *) {
            if interactive {
                self.glassEffect(.regular.interactive(), in: shape)
            } else {
                self.glassEffect(.regular, in: shape)
            }
        } else {
            self.background(.regularMaterial, in: shape)
        }
    }

    /// The prominent glass button style where it exists.
    @ViewBuilder
    func oynaProminentButton() -> some View {
        if #available(macOS 26.0, *) {
            self.buttonStyle(.glassProminent).tint(.oynaAccent)
        } else {
            self.buttonStyle(.borderedProminent).tint(.oynaAccent)
        }
    }

    @ViewBuilder
    func oynaGlassButton() -> some View {
        if #available(macOS 26.0, *) {
            self.buttonStyle(.glass)
        } else {
            self.buttonStyle(.bordered)
        }
    }
}

/// Plain words for the stream state (§3: no codec, fps or bitrate).
enum StreamQuality: Equatable {
    case connecting
    case sharp
    case adjusting
    case reconnecting
    case paused
    case ended

    var word: String {
        switch self {
        case .connecting: return L("quality.connecting", "Connecting…")
        case .sharp: return L("quality.sharp", "Sharp")
        case .adjusting: return L("quality.adjusting", "Adjusting for Wi-Fi")
        case .reconnecting: return L("quality.reconnecting", "Reconnecting…")
        case .paused: return L("quality.paused", "Paused")
        case .ended: return L("quality.ended", "Ended")
        }
    }

    var color: Color {
        switch self {
        case .sharp: return .green
        case .adjusting, .reconnecting, .connecting: return .orange
        case .paused, .ended: return .secondary
        }
    }
}

/// The developer toggle (N6): technical details stay one deliberate step away.
enum DeveloperMode {
    static var isOn: Bool {
        get { UserDefaults.standard.bool(forKey: "developerMode") }
        set { UserDefaults.standard.set(newValue, forKey: "developerMode") }
    }

    /// Option held, or the toggle in Settings → About.
    static var showsDetails: Bool {
        isOn || NSEvent.modifierFlags.contains(.option)
    }
}
