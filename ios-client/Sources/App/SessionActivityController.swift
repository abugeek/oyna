import Foundation
import WidgetKit

/// Keeps the Home Screen widgets' list of devices in step with the app's own.
///
/// It used to start a Live Activity for the open session too, but leaving the
/// app ends the session (iOS gives it no time to keep streaming), so the
/// activity could never show while it mattered. It was removed rather than
/// left as a promise.
@MainActor
enum SessionActivityController {
    /// Mirrors saved devices for the widgets, then asks them to redraw.
    static func publish(_ hosts: [SavedHost]) {
        SharedDevices.store(hosts.map { SharedDevice(id: $0.id, name: $0.name, lastUsed: $0.lastUsed) })
        WidgetCenter.shared.reloadTimelines(ofKind: "oyna.devices")
    }
}
