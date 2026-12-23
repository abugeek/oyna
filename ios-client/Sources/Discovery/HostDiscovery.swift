import Foundation
import Network
import Observation
import OynaStreamCore

enum LocalNetworkPermissionState: Equatable, Sendable {
    case unknown
    case granted
    case denied
}

@MainActor @Observable
final class HostDiscovery {
    private(set) var hosts: [DiscoveredHost] = []
    private(set) var status = ""
    private(set) var localNetworkPermission: LocalNetworkPermissionState = .unknown
    private var browser: NWBrowser?

    func start() {
        guard browser == nil else { return }
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_oyna._tcp", domain: "local."), using: .tcp)
        self.browser = browser
        browser.stateUpdateHandler = { [weak self] state in
            let message: String
            let permission: LocalNetworkPermissionState?
            switch state {
            case .failed(let error), .waiting(let error):
                message = "Discovery unavailable: \(error.localizedDescription)"
                if case .dns(let code) = error, code == -65555 {
                    permission = .denied
                } else {
                    permission = nil
                }
            case .ready:
                message = "Looking for nearby hosts…"
                permission = .granted
            default:
                return
            }
            Task { @MainActor in
                self?.status = message
                if let permission {
                    self?.localNetworkPermission = permission
                }
            }
        }
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let hosts = results.compactMap { result -> DiscoveredHost? in
                guard case .service(let name, _, let domain, _) = result.endpoint else { return nil }
                var txt: [String: String] = [:]
                if case .bonjour(let record) = result.metadata {
                    for (key, entry) in record {
                        if case .string(let value) = entry {
                            txt[key] = value
                        }
                    }
                }
                let advertisement = HostAdvertisement(txt: txt)
                // This device, while it shares its own screen.
                if let rid = advertisement.rid, rid == DiscoveredHost.ownRid { return nil }
                let resolved = DiscoveredHost.resolve(advertisement)
                let advertisedName = txt["name"]?.trimmingCharacters(in: .whitespacesAndNewlines)
                let displayName = (advertisedName?.isEmpty == false) ? advertisedName! : name
                return DiscoveredHost(
                    id: name + "." + domain,
                    name: displayName,
                    serviceName: name,
                    domain: domain,
                    advertisement: advertisement,
                    resolvedName: resolved.name,
                    resolvedKey: resolved.key,
                    resolvedKind: resolved.kind
                )
            }.sorted { lhs, rhs in
                // One Mac's login-window and user-session records sit next to
                // each other; otherwise the human name sorts first.
                let left = lhs.displayName
                let right = rhs.displayName
                return left.localizedStandardCompare(right) == .orderedAscending
            }
            Task { @MainActor in
                self?.localNetworkPermission = .granted
                self?.hosts = hosts
            }
        }
        browser.start(queue: DispatchQueue(label: "oyna.abugeek.discovery"))
    }

    func stop() { browser?.cancel(); browser = nil }
}
