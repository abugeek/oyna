import SwiftUI
#if os(iOS)
import UIKit

/// The moment covers the whole screen, whatever is open under it.
@MainActor
final class DropWindow {
    static var calm: Bool { UIAccessibility.isReduceMotionEnabled }
    private let window: UIWindow

    init?(_ moment: DropMoment, center: DropCenter) {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let scene = scenes.first(where: { $0.activationState == .foregroundActive }) ?? scenes.first else { return nil }
        if let behind = scene.windows.first(where: \.isKeyWindow) ?? scene.windows.first {
            moment.show(backdrop: Self.picture(of: behind))
        }
        window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        window.backgroundColor = .clear
        let host = UIHostingController(rootView: DropMomentView(moment: moment, center: center))
        host.view.backgroundColor = .clear
        window.rootViewController = host
        window.isHidden = false
    }

    private static func picture(of window: UIWindow) -> CGImage? {
        let format = UIGraphicsImageRendererFormat()
        format.scale = min(2, window.traitCollection.displayScale)
        format.opaque = true
        format.preferredRange = .standard
        return UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: false)
        }.cgImage
    }

    func takesClicks(_ takes: Bool) {}

    func close() {
        let window = window
        window.isUserInteractionEnabled = false
        UIView.animate(withDuration: 0.25, animations: { window.alpha = 0 }) { _ in
            window.isHidden = true
            window.rootViewController = nil
        }
    }
}

enum DropWords {
    static func announce(_ words: String) {
        UIAccessibility.post(notification: .announcement, argument: words)
    }
}
#else
import AppKit

/// A clear sheet over the whole screen: the light lies on the desktop.
@MainActor
final class DropWindow {
    static var calm: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

    /// A window without a title bar can't take keys unless it says so.
    private final class Sheet: NSPanel {
        override var canBecomeKey: Bool { true }
    }
    private let window: Sheet

    init?(_ moment: DropMoment, center: DropCenter) {
        // The screen the person is looking at.
        guard let screen = NSScreen.main ?? NSScreen.screens.first else { return nil }
        window = Sheet(contentRect: screen.frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        window.level = .screenSaver
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = false
        window.isReleasedWhenClosed = false
        window.hidesOnDeactivate = false
        window.contentView = NSHostingView(rootView: DropMomentView(moment: moment, center: center))
        window.setFrame(screen.frame, display: true)
        window.ignoresMouseEvents = moment.side == .receiver
        if moment.side == .sender { window.makeKeyAndOrderFront(nil) } else { window.orderFrontRegardless() }
    }

    /// Work goes on under a photo that arrives; only a question stops it.
    func takesClicks(_ takes: Bool) {
        window.ignoresMouseEvents = !takes
        if takes { window.makeKeyAndOrderFront(nil) }
    }

    func close() {
        let window = window
        window.ignoresMouseEvents = true
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = 0.25
            window.animator().alphaValue = 0
        }, completionHandler: {
            MainActor.assumeIsolated { window.orderOut(nil) }
        })
    }
}

enum DropWords {
    @MainActor static func announce(_ words: String) {
        NSAccessibility.post(element: NSApp as Any, notification: .announcementRequested, userInfo: [
            .announcement: words, .priority: NSAccessibilityPriorityLevel.high.rawValue,
        ])
    }
}
#endif
