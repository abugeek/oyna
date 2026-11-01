import Foundation
import Network
import Observation
import OynaStreamCore

@MainActor @Observable
final class HostDiscovery {
    private(set) var hosts: [DiscoveredHost] = []
    private(set) var status = ""
    private var browser: NWBrowser?

    func start() {
        guard browser == nil else { return }
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_oyna._tcp", domain: "local."), using: .tcp)
        self.browser = browser
        browser.stateUpdateHandler = { [weak self] state in
            let message: String
            switch state {
            case .failed(let error), .waiting(let error): message = "Discovery unavailable: \(error.localizedDescription)"
            case .ready: message = "Looking for nearby hosts…"
            default: return
            }
            Task { @MainActor in self?.status = message }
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
                // Plan 14 PR2: a trusted host's rid resolves to its real name;
                // a stranger's stays the neutral label it advertised.
                let resolved = DiscoveredHost.resolve(advertisement)
                return DiscoveredHost(
                    id: name + "." + domain,
                    name: name,
                    serviceName: name,
                    domain: domain,
                    advertisement: advertisement,
                    resolvedName: resolved.name,
                    resolvedKey: resolved.key
                )
            }.sorted { lhs, rhs in
                // One Mac's login-window and user-session records sit next to
                // each other; otherwise the human name sorts first.
                let left = lhs.displayName
                let right = rhs.displayName
                return left.localizedStandardCompare(right) == .orderedAscending
            }
            Task { @MainActor in self?.hosts = hosts }
        }
        browser.start(queue: DispatchQueue(label: "oyna.abugeek.discovery"))
    }

    func stop() { browser?.cancel(); browser = nil }
}
