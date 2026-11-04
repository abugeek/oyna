import Foundation
import ServiceManagement

/// Registers the privileged daemon with launchd (plan 02 M2).
///
/// `SMAppService.daemon` reads the job from
/// `Contents/Library/LaunchDaemons/dev.oyna.hostapp.privileged.plist`. The
/// first registration usually needs the person to approve the item in System
/// Settings > General > Login Items; until then the status is
/// `.requiresApproval` and the first XPC call cannot reach the daemon.
public enum LoginWindowService {
    /// The plist file name inside the app bundle (not the label).
    public static let plistName = "oyna.abugeek.macos.privileged.plist"

    /// The daemon's registration status.
    public static var status: SMAppService.Status {
        service.status
    }

    /// Registers the daemon; safe to call when it is already registered.
    public static func register() throws {
        try service.register()
    }

    /// Unregisters the daemon. The installed login-window agent is not removed
    /// by this; the app asks the daemon to do that first.
    public static func unregister() throws {
        try service.unregister()
    }

    /// Opens the Login Items settings page so the person can approve the item.
    public static func openApprovalSettings() {
        SMAppService.openSystemSettingsLoginItems()
    }

    private static var service: SMAppService {
        SMAppService.daemon(plistName: plistName)
    }
}
