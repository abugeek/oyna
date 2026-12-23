import Darwin
import Foundation
import Network

/// One resolved Oyna service. The system Bonjour daemon owns the multicast
/// sockets and DNS parser. Oyna only consumes resolved addresses and TXT keys.
public struct BonjourEndpoint: Equatable, Sendable {
    public let name: String
    public let port: UInt16
    public let addresses: [String]
    public let role: String
    public let security: String
    public let rid: String?

    init?(instance: String, port: Int, addresses: [Data], txt: Data?) {
        guard let port = UInt16(exactly: port), port != 0 else { return nil }
        let ips = addresses.prefix(32).compactMap(Self.numericAddress)
        guard !ips.isEmpty else { return nil }
        // A valueless key can be NSNull in NetService's [String: Data]
        // dictionary. NWTXTRecord distinguishes it from a string.
        let values = txt.map { NWTXTRecord($0) }
        func value(_ key: String) -> String? {
            guard let string = values?[key] else { return nil }
            let trimmed = string.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        }
        self.name = value("name") ?? instance
        self.port = port
        self.addresses = ips
        self.role = value("role") ?? "host"
        self.security = value("security") ?? "unknown"
        self.rid = value("rid")
    }

    // NetService returns Darwin sockaddr values as opaque, potentially
    // unaligned Data. Check the family and size before accessing either layout.
    static func numericAddress(_ data: Data) -> String? {
        guard data.count >= 2, Int(data[data.startIndex]) == data.count else { return nil }
        let family = Int32(data[data.startIndex + 1])
        var text = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
        switch family {
        case AF_INET where data.count == MemoryLayout<sockaddr_in>.size:
            var ip = data.withUnsafeBytes { $0.loadUnaligned(as: sockaddr_in.self) }.sin_addr
            guard inet_ntop(family, &ip, &text, socklen_t(text.count)) != nil else { return nil }
        case AF_INET6 where data.count == MemoryLayout<sockaddr_in6>.size:
            var ip = data.withUnsafeBytes { $0.loadUnaligned(as: sockaddr_in6.self) }.sin6_addr
            guard inet_ntop(family, &ip, &text, socklen_t(text.count)) != nil else { return nil }
        default:
            return nil
        }
        return String(cString: text)
    }
}

/// One live subscription shared by visible device lists. All Foundation
/// callbacks run on the main run loop where the browser is started.
@MainActor
public final class BonjourBrowser: NSObject, @preconcurrency NetServiceBrowserDelegate, @preconcurrency NetServiceDelegate {
    private var browser: NetServiceBrowser?
    private var services: [String: NetService] = [:]
    private var failed = Set<String>()
    private var results: [String: BonjourEndpoint] = [:]
    private var onChange: (([BonjourEndpoint]) -> Void)?

    public func start(onChange: @escaping ([BonjourEndpoint]) -> Void) {
        guard self.onChange == nil else { return }
        self.onChange = onChange
        search()
    }

    private func search() {
        let browser = NetServiceBrowser()
        self.browser = browser
        browser.delegate = self
        browser.searchForServices(ofType: "_oyna._tcp.", inDomain: "local.")
    }

    public func stop() {
        onChange = nil
        reset()
    }

    private func reset() {
        browser?.delegate = nil
        browser?.stop()
        browser = nil
        for service in services.values { cancel(service) }
        services.removeAll()
        failed.removeAll()
        results.removeAll()
    }

    /// Reuse the fallback timer after a network change or a resolution timeout.
    public func retryUnresolved() {
        guard onChange != nil else { return }
        guard browser != nil else { return search() }
        let retry = failed
        failed.removeAll()
        for name in retry { services[name]?.resolve(withTimeout: 4) }
    }

    public func netServiceBrowser(_ browser: NetServiceBrowser, didNotSearch errorDict: [String: NSNumber]) {
        guard browser === self.browser else { return }
        reset()
        publish()
    }

    private func cancel(_ service: NetService) {
        service.delegate = nil
        service.stopMonitoring()
        service.stop()
    }

    public func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        guard browser === self.browser, services[service.name] == nil, services.count < 128 else { return }
        services[service.name] = service
        service.delegate = self
        service.resolve(withTimeout: 4)
    }

    public func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        guard browser === self.browser, let previous = services.removeValue(forKey: service.name) else { return }
        cancel(previous)
        failed.remove(service.name)
        if results.removeValue(forKey: service.name) != nil { publish() }
    }

    public func netService(_ sender: NetService, didNotResolve errorDict: [String: NSNumber]) {
        guard sender === services[sender.name] else { return }
        failed.insert(sender.name)
    }

    public func netServiceDidResolveAddress(_ sender: NetService) {
        guard sender === services[sender.name] else { return }
        failed.remove(sender.name)
        if results[sender.name] == nil { sender.startMonitoring() }
        update(sender, txt: sender.txtRecordData())
    }

    public func netService(_ sender: NetService, didUpdateTXTRecord data: Data) {
        guard sender === services[sender.name] else { return }
        update(sender, txt: data)
    }

    private func update(_ sender: NetService, txt: Data?) {
        guard let endpoint = BonjourEndpoint(instance: sender.name, port: sender.port,
                                             addresses: sender.addresses ?? [], txt: txt),
              results[sender.name] != endpoint else { return }
        results[sender.name] = endpoint
        publish()
    }

    private func publish() {
        onChange?(results.keys.sorted().compactMap { results[$0] })
    }
}
