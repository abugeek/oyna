import Foundation

/// Advertises the OynaStream listener over Bonjour so the Windows app can
/// list nearby Macs instead of requiring a manually typed IP address.
///
/// The service type matches the Rust `bonjour-discovery` scanner
/// (`_oyna._tcp`), which the existing RFB host already advertises.
public final class HostAdvertiser: NSObject, NetServiceDelegate {
    private let port: UInt16
    private let paired: Bool
    private let explicitName: String?
    /// `host` for the user-session host, `loginwindow` for the plan 02 helper.
    /// A viewer groups the two into one Mac by the advertised name today; the
    /// plan's rotating `rid` replaces that in plan 14.
    private let role: String
    private var service: NetService?
    private var thread: Thread?

    public init(port: UInt16, paired: Bool = false, name: String? = nil, role: String = "host") {
        self.port = port
        self.paired = paired
        self.explicitName = name
        self.role = role
    }

    public func start() {
        let name = explicitName ?? Host.current().localizedName ?? "Oyna Host"
        let thread = Thread { [weak self] in
            guard let self else { return }
            let service = NetService(
                domain: "local.",
                type: "_oyna._tcp.",
                name: name,
                port: Int32(self.port)
            )
            service.delegate = self

            var txt: [String: Data] = [:]
            txt["name"] = Data(name.utf8)
            txt["codec"] = Data("h264,hevc".utf8)
            txt["ver"] = Data("1".utf8)
            txt["path"] = Data("oynastream".utf8)
            txt["security"] = Data((self.paired ? "pinned-tls13" : "legacy").utf8)
            txt["role"] = Data(self.role.utf8)
            txt["features"] = Data("audio,clipboard,displays".utf8)
            service.setTXTRecord(NetService.data(fromTXTRecord: txt))

            service.schedule(in: .current, forMode: .default)
            service.publish()
            self.service = service
            RunLoop.current.run()
        }
        thread.name = "oyna.bonjour"
        thread.start()
        self.thread = thread
        log("advertising \"\(name)\" on _oyna._tcp port \(port)")
    }

    public func stop() {
        service?.stop()
        service = nil
    }

    public func netServiceDidPublish(_ sender: NetService) {
        log("bonjour: published \(sender.name)")
    }

    public func netService(_ sender: NetService, didNotPublish errorDict: [String: NSNumber]) {
        log("bonjour: publish failed \(errorDict)")
    }

    public func netServiceDidStop(_ sender: NetService) {
        log("bonjour: stopped \(sender.name)")
    }
}
