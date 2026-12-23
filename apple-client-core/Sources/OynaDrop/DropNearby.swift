import Foundation
import Network
import OynaStreamCore

/// A service that takes Drops, as Bonjour shows it.
struct DropSpot: Equatable, Sendable {
    let service: String
    let host: String
    let port: UInt16
    let sighting: DropSighting
}

/// Publishes this device on `_oyna-drop._tcp` and finds the others there.
///
/// `NetService` and not Network.framework, because it can publish a port that
/// another library listens on, and says the address it found.
@MainActor
final class DropNearby: NSObject, @preconcurrency NetServiceBrowserDelegate, @preconcurrency NetServiceDelegate {
    private static let type = "_oyna-drop._tcp."

    var onChange: (([DropSpot]) -> Void)?
    private var browser: NetServiceBrowser?
    private var published: NetService?
    private var found: [String: NetService] = [:]
    private var spots: [String: DropSpot] = [:]

    func search() {
        guard browser == nil else { return }
        let browser = NetServiceBrowser()
        self.browser = browser
        browser.delegate = self
        browser.searchForServices(ofType: Self.type, inDomain: "local.")
    }

    func stopSearch() {
        browser?.delegate = nil
        browser?.stop()
        browser = nil
        found.values.forEach(forget)
        found.removeAll()
        spots.removeAll()
        onChange?([])
    }

    /// Replaces what this device says about itself; `nil` says nothing.
    func publish(_ advertisement: DropAdvertisement?, port: UInt16) {
        published?.delegate = nil
        published?.stop()
        published = nil
        guard let advertisement else { return }
        let service = NetService(domain: "local.", type: Self.type, name: advertisement.serviceName, port: Int32(port))
        service.setTXTRecord(NetService.data(fromTXTRecord: advertisement.txt.mapValues { Data($0.utf8) }))
        service.delegate = self
        service.publish()
        published = service
    }

    private func forget(_ service: NetService) {
        service.delegate = nil
        service.stopMonitoring()
        service.stop()
    }

    // MARK: What Bonjour says, on the main run loop

    func netServiceBrowser(_ browser: NetServiceBrowser, didNotSearch errorDict: [String: NSNumber]) {
        guard browser === self.browser else { return }
        self.browser = nil
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 3_000_000_000)
            if self?.onChange != nil { self?.search() }
        }
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        // The limit is for a network that is full of false services.
        guard browser === self.browser, found[service.name] == nil, found.count < 128 else { return }
        found[service.name] = service
        service.delegate = self
        service.resolve(withTimeout: 10)
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        guard browser === self.browser, let known = found.removeValue(forKey: service.name) else { return }
        forget(known)
        if spots.removeValue(forKey: service.name) != nil { tell() }
    }

    func netServiceDidResolveAddress(_ sender: NetService) {
        guard sender === found[sender.name] else { return }
        if spots[sender.name] == nil { sender.startMonitoring() }
        update(sender, txt: sender.txtRecordData())
    }

    func netService(_ sender: NetService, didUpdateTXTRecord data: Data) {
        guard sender === found[sender.name] else { return }
        update(sender, txt: data)
    }

    private func update(_ service: NetService, txt: Data?) {
        // NWTXTRecord copes with a key that has no value; NetService does not.
        let record = txt.map { NWTXTRecord($0) }?.dictionary ?? [:]
        guard let port = UInt16(exactly: service.port), port != 0,
              let host = Self.address(service.addresses ?? []),
              let sighting = readDropAdvertisement(txt: record) else {
            if spots.removeValue(forKey: service.name) != nil { tell() }
            return
        }
        let spot = DropSpot(service: service.name, host: host, port: port, sighting: sighting)
        guard spots[service.name] != spot else { return }
        spots[service.name] = spot
        tell()
    }

    private func tell() {
        onChange?(spots.keys.sorted().compactMap { spots[$0] })
    }

    /// The first IPv4 address, or else any, as text.
    nonisolated static func address(_ addresses: [Data]) -> String? {
        let known = addresses.prefix(32).compactMap { data -> (family: UInt8, text: String)? in
            guard data.count >= 2, data.count <= MemoryLayout<sockaddr_storage>.size,
                  Int(data[data.startIndex]) == data.count else { return nil }
            var storage = sockaddr_storage()
            withUnsafeMutableBytes(of: &storage) { $0.copyBytes(from: data) }
            var text = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            let failed = withUnsafePointer(to: &storage) { pointer in
                pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    getnameinfo($0, socklen_t(data.count), &text, socklen_t(text.count), nil, 0, NI_NUMERICHOST)
                }
            }
            guard failed == 0 else { return nil }
            return (data[data.startIndex + 1], String(decoding: text.prefix { $0 != 0 }.map(UInt8.init(bitPattern:)), as: UTF8.self))
        }
        return (known.first { $0.family == UInt8(AF_INET) } ?? known.first)?.text
    }
}
