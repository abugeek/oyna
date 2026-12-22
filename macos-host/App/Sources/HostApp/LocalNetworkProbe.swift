import AppKit
import Foundation
import Network

/// Whether macOS lets Oyna use the local network.
///
/// macOS gives no API to read the Local Network grant, so this browses for
/// Oyna's own Bonjour service the way the device list does: the first browse
/// raises the system prompt, and a refusal comes back as a policy-denied DNS
/// error instead of an empty list. Without this check a denied grant looked
/// exactly like "nothing nearby".
@MainActor
final class LocalNetworkProbe: ObservableObject {
    enum Access: Equatable {
        case checking
        case allowed
        case denied
    }

    static let shared = LocalNetworkProbe()

    @Published private(set) var access: Access = .checking

    private var browser: NWBrowser?

    /// `kDNSServiceErr_PolicyDenied`: the Local Network switch is off.
    private static let policyDenied: Int32 = -65570

    /// Starts (or restarts) the check. Cheap: one Bonjour browse, kept open so
    /// a change in System Settings is picked up while the app runs.
    func check() {
        browser?.cancel()
        let parameters = NWParameters()
        parameters.includePeerToPeer = false
        let browser = NWBrowser(for: .bonjour(type: "_oyna._tcp", domain: nil), using: parameters)
        browser.stateUpdateHandler = { [weak self] state in
            Task { @MainActor in self?.update(state) }
        }
        browser.start(queue: .main)
        self.browser = browser
    }

    private func update(_ state: NWBrowser.State) {
        switch state {
        case .ready:
            access = .allowed
        case .waiting(let error), .failed(let error):
            if case .dns(let code) = error, code == Self.policyDenied {
                access = .denied
            }
        default:
            break
        }
    }

    /// System Settings > Privacy & Security > Local Network.
    func openSettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork") {
            NSWorkspace.shared.open(url)
        }
    }
}
