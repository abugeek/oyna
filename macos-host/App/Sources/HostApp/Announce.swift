import AppKit
import OynaHostKit

/// Speaks a short message through VoiceOver.
///
/// Plan 15 AX2: connection, pause and pairing changes must be announced, because
/// a blind person has no reason to open the menu bar to discover that someone
/// started watching. `NSAccessibility.post` is the only supported way to make
/// VoiceOver say something that is not a focused control.
@MainActor
enum Announce {
    static func say(_ message: String, urgent: Bool = false) {
        guard NSWorkspace.shared.isVoiceOverEnabled else { return }
        let userInfo: [NSAccessibility.NotificationUserInfoKey: Any] = [
            .announcement: message,
            .priority: (urgent ? NSAccessibilityPriorityLevel.high
                               : NSAccessibilityPriorityLevel.medium).rawValue,
        ]
        NSAccessibility.post(element: NSApp as Any, notification: .announcementRequested, userInfo: userInfo)
        OynaHostKit.log("announce: \(message)")
    }
}
