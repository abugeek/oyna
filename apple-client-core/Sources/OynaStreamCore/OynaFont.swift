import CoreText
import Foundation
import SwiftUI

/// Onest, the interface typeface for titles and the pairing digits
/// (assets/brand/oyna/fonts). The app bundles `Onest-SemiBold.ttf`; when a
/// build left it out, everything falls back to the system rounded face, so a
/// missing font never shows as a missing glyph.
public enum OynaFont {
    public static let semiBoldName = "Onest-SemiBold"

    /// Registers the bundled font for this process once. Safe to call often.
    public static func register(in bundle: Bundle = .main) {
        _ = registration(bundle)
    }

    /// Whether Onest resolved; false until `register` finds the file.
    public static var isAvailable: Bool {
        register()
        let font = CTFontCreateWithName(semiBoldName as CFString, 12, nil)
        return (CTFontCopyPostScriptName(font) as String) == semiBoldName
    }

    /// A title in Onest that still follows Dynamic Type through `style`.
    public static func title(size: CGFloat, relativeTo style: Font.TextStyle = .title) -> Font {
        isAvailable ? .custom(semiBoldName, size: size, relativeTo: style)
            : .system(size: size, weight: .semibold, design: .rounded)
    }

    /// A section or sheet title, the size of the platform's `.title2`.
    public static var title2: Font {
        #if os(macOS)
        title(size: 17, relativeTo: .title2)
        #else
        title(size: 22, relativeTo: .title2)
        #endif
    }

    /// A page or onboarding title, the size of the platform's `.largeTitle`.
    public static var largeTitle: Font {
        #if os(macOS)
        title(size: 26, relativeTo: .largeTitle)
        #else
        title(size: 34, relativeTo: .largeTitle)
        #endif
    }

    /// The six pairing digits: Onest, one width per digit.
    public static func digits(size: CGFloat) -> Font {
        title(size: size, relativeTo: .largeTitle).monospacedDigit()
    }

    nonisolated(unsafe) private static var registered: Set<String> = []
    private static let lock = NSLock()

    private static func registration(_ bundle: Bundle) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if registered.contains(bundle.bundlePath) { return true }
        guard let url = bundle.url(forResource: semiBoldName, withExtension: "ttf") else { return false }
        var error: Unmanaged<CFError>?
        // Already registered (by Info.plist or an earlier call) also counts.
        if CTFontManagerRegisterFontsForURL(url as CFURL, .process, &error) || error != nil {
            registered.insert(bundle.bundlePath)
        }
        return true
    }
}
