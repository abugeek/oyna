import Foundation
import Network
import Observation

@MainActor @Observable
final class HostDiscovery {
    private(set) var hosts: [DiscoveredHost] = []
    private(set) var status = ""
    private var browser: NWBrowser?

    func start() {
        guard browser == nil else { return }
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_orchardpane._tcp", domain: "local."), using: .tcp)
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
                var paired = false
                if case .bonjour(let txt) = result.metadata { paired = txt["security"] == "pinned-tls13" }
                return DiscoveredHost(id: name + "." + domain, name: name, serviceName: name, domain: domain, paired: paired)
            }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
            Task { @MainActor in self?.hosts = hosts }
        }
        browser.start(queue: DispatchQueue(label: "dev.orchardpane.discovery"))
    }

    func stop() {
        browser?.cancel()
        browser = nil
    }
}
