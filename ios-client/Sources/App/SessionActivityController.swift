import ActivityKit
import Foundation
import WidgetKit

/// Starts, updates and ends the Live Activity of an open session, and keeps
/// the Home Screen widgets' list of devices in step with the app's own.
@MainActor
final class SessionActivityController {
    static let shared = SessionActivityController()
    private var activity: Activity<SessionActivityAttributes>?

    /// A picture arrived. A reconnect to the same device keeps its activity
    /// and its timer; another device starts a new one.
    func live(deviceID: UUID, name: String) {
        if let activity, activity.attributes.deviceID == deviceID {
            update(isLive: true)
            return
        }
        guard ActivityAuthorizationInfo().areActivitiesEnabled else { return }
        end()
        let attributes = SessionActivityAttributes(deviceID: deviceID, deviceName: name, startedAt: .now)
        let state = SessionActivityAttributes.ContentState(isLive: true)
        activity = try? Activity.request(attributes: attributes, content: .init(state: state, staleDate: nil))
    }

    /// The connection dropped and is being restored.
    func reconnecting() {
        update(isLive: false)
    }

    private func update(isLive: Bool) {
        guard let activity else { return }
        let state = SessionActivityAttributes.ContentState(isLive: isLive)
        nonisolated(unsafe) let current = activity
        Task { await current.update(.init(state: state, staleDate: nil)) }
    }

    func end() {
        guard let activity else { return }
        self.activity = nil
        nonisolated(unsafe) let current = activity
        Task { await current.end(nil, dismissalPolicy: .immediate) }
    }

    /// Mirrors saved devices for the widgets, then asks them to redraw.
    static func publish(_ hosts: [SavedHost]) {
        SharedDevices.store(hosts.map { SharedDevice(id: $0.id, name: $0.name, lastUsed: $0.lastUsed) })
        WidgetCenter.shared.reloadTimelines(ofKind: "oyna.devices")
    }
}
