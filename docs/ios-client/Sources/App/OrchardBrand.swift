import SwiftUI
import UIKit

public extension Color {
    static let orchardAccent = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0.663, green: 0.725, blue: 0.596, alpha: 1)
            : UIColor(red: 0.286, green: 0.384, blue: 0.220, alpha: 1)
    })
    static let orchardEmerald = orchardAccent
    static let orchardMint = orchardAccent
    static let orchardCyan = orchardAccent
    static let orchardObsidian = Color(uiColor: .systemBackground)
    static let orchardSurface = Color(uiColor: .secondarySystemBackground)
}
public struct OrchardMarkShape: Shape {
    public func path(in rect: CGRect) -> Path {
        var path = Path()
        for x in [CGFloat(0.09), CGFloat(0.56)] {
            path.move(to: CGPoint(x: rect.width * x, y: rect.height * 0.28))
            path.addLine(to: CGPoint(x: rect.width * (x + 0.34), y: rect.height * 0.12))
            path.addLine(to: CGPoint(x: rect.width * (x + 0.34), y: rect.height * 0.88))
            path.addLine(to: CGPoint(x: rect.width * x, y: rect.height * 0.88))
            path.closeSubpath()
        }
        return path
    }
}
public struct OrchardMarkView: View {
    public var size: CGFloat = 36
    public init(size: CGFloat = 36) { self.size = size }
    public var body: some View {
        OrchardMarkShape().fill(Color.orchardAccent).frame(width: size, height: size).accessibilityHidden(true)
    }
}
public struct OrchardLogoView: View {
    public var size: CGFloat = 32
    public var showSubtitle: Bool = false
    public init(size: CGFloat = 32, showSubtitle: Bool = false) { self.size = size; self.showSubtitle = showSubtitle }
    public var body: some View {
        HStack(spacing: 12) {
            OrchardMarkView(size: size)
            Text("OrchardPane").font(.title2.weight(.semibold)).foregroundStyle(.primary)
        }.accessibilityElement(children: .combine)
    }
}
