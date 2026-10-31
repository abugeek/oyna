import Foundation
import ServiceManagement

/// "Start with this Mac" through `SMAppService.mainApp` (macOS 13+). Registering
/// the main app is enough for a menu-bar host: no helper bundle, no login item
/// plist, and the state survives app updates as long as the signature does.
@MainActor
public final class LoginItem: ObservableObject {
    @Published public private(set) var enabled: Bool
    @Published public private(set) var lastError: String?

    private let service = SMAppService.mainApp

    public init() {
        enabled = service.status == .enabled
    }

    public func refresh() {
        enabled = service.status == .enabled
    }

    public func setEnabled(_ wanted: Bool) {
        lastError = nil
        do {
            if wanted {
                try service.register()
            } else {
                try service.unregister()
            }
            enabled = service.status == .enabled
        } catch {
            enabled = service.status == .enabled
            lastError = error.localizedDescription
        }
    }

    /// Shown in onboarding so a refusal is explained rather than silent. A
    /// person can always turn the login item off again in System Settings.
    public var statusText: String {
        if let lastError { return "Could not change login item: \(lastError)" }
        return enabled ? "Oyna Host starts when you sign in" : "Oyna Host starts manually"
    }
}
