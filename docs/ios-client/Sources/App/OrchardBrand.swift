import SwiftUI

public extension Color {
    static let orchardEmerald = Color(red: 0.063, green: 0.725, blue: 0.506) // #10B981
    static let orchardMint = Color(red: 0.204, green: 0.827, blue: 0.600)    // #34D399
    static let orchardCyan = Color(red: 0.024, green: 0.714, blue: 0.831)    // #06B6D4
    static let orchardObsidian = Color(red: 0.035, green: 0.051, blue: 0.086) // #090D16
    static let orchardSurface = Color(red: 0.071, green: 0.094, blue: 0.149)  // #121826
}

public struct OrchardMarkShape: Shape {
    public func path(in rect: CGRect) -> Path {
        var path = Path()
        let w = rect.width
        let h = rect.height
        
        // Leaf master contour
        path.move(to: CGPoint(x: w * 0.24, y: h * 0.76))
        path.addCurve(
            to: CGPoint(x: w * 0.76, y: h * 0.24),
            control1: CGPoint(x: w * 0.26, y: h * 0.52),
            control2: CGPoint(x: w * 0.48, y: h * 0.26)
        )
        path.addCurve(
            to: CGPoint(x: w * 0.24, y: h * 0.76),
            control1: CGPoint(x: w * 0.74, y: h * 0.48),
            control2: CGPoint(x: w * 0.52, y: h * 0.74)
        )
        path.closeSubpath()
        return path
    }
}

public struct OrchardMarkView: View {
    public var size: CGFloat = 36
    
    public init(size: CGFloat = 36) {
        self.size = size
    }
    
    public var body: some View {
        ZStack {
            // Back Frosted Display Pane
            RoundedRectangle(cornerRadius: size * 0.18, style: .continuous)
                .stroke(Color.white.opacity(0.2), lineWidth: 1.5)
                .background(RoundedRectangle(cornerRadius: size * 0.18, style: .continuous).fill(Color.orchardSurface.opacity(0.5)))
                .frame(width: size * 0.58, height: size * 0.58)
                .rotationEffect(.degrees(45))
                .offset(x: size * 0.10, y: -size * 0.10)

            // Front Viewport Pane
            RoundedRectangle(cornerRadius: size * 0.18, style: .continuous)
                .stroke(
                    LinearGradient(
                        colors: [Color.white.opacity(0.5), Color.orchardCyan.opacity(0.3)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    ),
                    lineWidth: 1.8
                )
                .background(RoundedRectangle(cornerRadius: size * 0.18, style: .continuous).fill(Color.orchardObsidian.opacity(0.85)))
                .frame(width: size * 0.58, height: size * 0.58)
                .rotationEffect(.degrees(45))
                .offset(x: -size * 0.08, y: size * 0.08)

            // Radiant Emerald Leaf Aperture
            OrchardMarkShape()
                .fill(
                    LinearGradient(
                        colors: [Color.orchardCyan.opacity(0.3), Color.orchardEmerald.opacity(0.5)],
                        startPoint: .bottomLeading,
                        endPoint: .topTrailing
                    )
                )
                .frame(width: size, height: size)

            OrchardMarkShape()
                .stroke(
                    LinearGradient(
                        colors: [Color.orchardCyan, Color.orchardEmerald, Color.orchardMint],
                        startPoint: .bottomLeading,
                        endPoint: .topTrailing
                    ),
                    lineWidth: max(2, size * 0.065)
                )
                .frame(width: size, height: size)

            // Central Laser Stream Beam
            Path { path in
                path.move(to: CGPoint(x: size * 0.24, y: size * 0.76))
                path.addLine(to: CGPoint(x: size * 0.76, y: size * 0.24))
            }
            .stroke(Color.white, style: StrokeStyle(lineWidth: max(1.5, size * 0.04), lineCap: .round))
            .frame(width: size, height: size)

            // Optical Flare Nodes
            Circle()
                .fill(Color.orchardCyan)
                .frame(width: size * 0.14, height: size * 0.14)
                .position(x: size * 0.24, y: size * 0.76)

            Circle()
                .fill(Color.white)
                .frame(width: size * 0.08, height: size * 0.08)
                .position(x: size * 0.24, y: size * 0.76)

            Circle()
                .fill(Color.orchardMint)
                .frame(width: size * 0.18, height: size * 0.18)
                .position(x: size * 0.76, y: size * 0.24)

            Circle()
                .fill(Color.white)
                .frame(width: size * 0.10, height: size * 0.10)
                .position(x: size * 0.76, y: size * 0.24)
        }
        .frame(width: size, height: size)
    }
}

public struct OrchardLogoView: View {
    public var size: CGFloat = 32
    public var showSubtitle: Bool = false
    
    public init(size: CGFloat = 32, showSubtitle: Bool = false) {
        self.size = size
        self.showSubtitle = showSubtitle
    }
    
    public var body: some View {
        HStack(spacing: size * 0.35) {
            OrchardMarkView(size: size)
            
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 0) {
                    Text("Orchard")
                        .font(.system(size: size * 0.65, weight: .bold, design: .default))
                        .foregroundStyle(.primary)
                    Text("Pane")
                        .font(.system(size: size * 0.65, weight: .semibold, design: .default))
                        .foregroundStyle(Color.orchardEmerald)
                }
                
                if showSubtitle {
                    Text("ULTRA-STREAM DISPLAY ENGINE")
                        .font(.system(size: max(8, size * 0.26), weight: .semibold, design: .monospaced))
                        .tracking(1.5)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }
}
