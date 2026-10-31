import Darwin
import Foundation
import OrchardStreamCore

/// Terminates the core's mutual TLS on the public port and proxies plaintext to
/// the loopback backend, exactly like the old pinned-code listener did.
///
/// The proxy passes the exporter media keys to the backend in the `OPI2`
/// preamble so OPV2 stays encrypted per session, and the device's control
/// permission so a view-only device cannot inject input.
final class CoreListener {
    private let port: UInt16
    private let backendPort: UInt16
    private let device: CoreDevice
    private let approvals: ApprovalRelay
    private let autoAcceptPairing: Bool
    private let acceptOneOff: Bool
    private let typedPairing: Bool
    private let queue = DispatchQueue(label: "orchardpane.core.listener")
    private var listenFD: Int32 = -1
    private var running = true

    init(
        port: UInt16,
        backendPort: UInt16,
        device: CoreDevice,
        approvals: ApprovalRelay,
        autoAcceptPairing: Bool,
        acceptOneOff: Bool = false,
        typedPairing: Bool = false
    ) throws {
        self.port = port
        self.backendPort = backendPort
        self.device = device
        self.approvals = approvals
        self.autoAcceptPairing = autoAcceptPairing
        self.acceptOneOff = acceptOneOff
        self.typedPairing = typedPairing
    }

    func start() {
        queue.async { [weak self] in self?.run() }
    }

    func stop() {
        running = false
        if listenFD >= 0 {
            close(listenFD)
            listenFD = -1
        }
    }

    private func run() {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else {
            log("device listener socket failed: \(String(cString: strerror(errno)))")
            return
        }
        listenFD = fd
        var reuse: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout<Int32>.size))
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &reuse, socklen_t(MemoryLayout<Int32>.size))
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = port.bigEndian
        address.sin_addr.s_addr = INADDR_ANY
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, listen(fd, 8) == 0 else {
            log("device listener bind/listen failed: \(String(cString: strerror(errno)))")
            close(fd)
            listenFD = -1
            return
        }
        log("trusted-device listener on 0.0.0.0:\(port)")
        while running {
            var peer = sockaddr_in()
            var length = socklen_t(MemoryLayout<sockaddr_in>.size)
            let client = withUnsafeMutablePointer(to: &peer) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { accept(fd, $0, &length) }
            }
            if client < 0 {
                if running { log("device accept failed: \(String(cString: strerror(errno)))") }
                continue
            }
            var one: Int32 = 1
            setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
            CoreTls.setTimeouts(fd: client, seconds: 20)
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.handle(client)
            }
        }
    }

    private func handle(_ fd: Int32) {
        defer { close(fd) }
        let peer = peerIPv4(fd) ?? "unknown"
        do {
            let session = try CoreTls.acceptServer(fd: fd, core: device)
            CoreTls.setTimeouts(fd: fd, seconds: 600)
            if session.isPairing() {
                log("pairing comparison from \(peer)")
                try CoreTls.pairServer(session: session, fd: fd, core: device) { [weak self] shown in
                    self?.askPairing(shown, peer: peer) ?? .reject
                }
                log("paired with \(peer)")
                return
            }
            if session.isOnce() {
                guard let keys = try? session.sessionKeys() else {
                    log("one-off request from \(peer) has no exporter keys")
                    return
                }
                log("one-off access request from an unknown device at \(peer)")
                guard let requester = session.peerPublicKey() else {
                    log("one-off request from \(peer) has no identity certificate")
                    return
                }
                let mayControl: Bool
                if acceptOneOff {
                    log("auto-accepting one-off access from \(peer)")
                    mayControl = true
                } else {
                    let request: Data
                    do {
                        request = try approvals.request(
                            requesterKey: requester,
                            name: "An unpaired device",
                            platform: .unknown
                        )
                    } catch {
                        log("could not request approval: \(error)")
                        return
                    }
                    log("sent the approval request to trusted devices")
                    guard approvals.wait(request, timeout: 120) else {
                        log("one-off access from \(peer) was not approved in time")
                        return
                    }
                    log("a trusted device approved one-off access from \(peer)")
                    // The approval carries the permissions the approving device
                    // chose; serve the same control bit the Windows host does.
                    mayControl = device.allows(requester, view: true, control: true)
                }
                log("one-off session with \(peer): \(mayControl ? "control after ten seconds" : "watch only"), one hour at most")
                try bridge(
                    session: session,
                    fd: fd,
                    peer: peer,
                    control: mayControl,
                    keys: keys,
                    controlDelay: mayControl,
                    timeLimit: 3_600
                )
                return
            }
            guard let key = session.peerPublicKey() else {
                log("device \(peer) sent no identity certificate")
                return
            }
            guard let trusted = device.device(forKey: key) else {
                log("refusing unknown device \(peer)")
                return
            }
            guard device.allows(key, view: true, control: false) else {
                log("device \(trusted.name) at \(peer) has no view permission")
                return
            }
            let control = device.allows(key, view: false, control: true)
            log("trusted device \(trusted.name) at \(peer) connected (control=\(control))")
            let keys = try? session.sessionKeys()
            var sink: UUID?
            try bridge(
                session: session,
                fd: fd,
                peer: peer,
                control: control,
                keys: keys,
                onReady: { [weak self] channel in
                    guard self != nil else { return }
                    sink = self?.approvals.register { request in
                        let packet = encodePacket(
                            type: .approvalRequest,
                            flags: 0,
                            seq: 0,
                            payload: request
                        )
                        try? channel.writePlaintext(packet)
                    }
                    if let pending = self?.approvals.currentRequest() {
                        let packet = encodePacket(
                            type: .approvalRequest,
                            flags: 0,
                            seq: 0,
                            payload: pending
                        )
                        try? channel.writePlaintext(packet)
                    }
                }
            )
            if let sink {
                approvals.unregister(sink)
            }
        } catch {
            log("device connection from \(peer): \(error)")
        }
    }

    private func bridge(
        session: TlsSession,
        fd: Int32,
        peer: String,
        control: Bool,
        keys: SessionSecrets?,
        controlDelay: Bool = false,
        timeLimit: TimeInterval? = nil,
        onReady: ((CoreTlsChannel) -> Void)? = nil
    ) throws {
        let backend = socket(AF_INET, SOCK_STREAM, 0)
        guard backend >= 0 else { throw CoreDeviceError.tls("backend socket failed") }
        defer { close(backend) }
        var one: Int32 = 1
        setsockopt(backend, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = backendPort.bigEndian
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(backend, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard connected == 0 else {
            throw CoreDeviceError.tls("backend connect failed: \(String(cString: strerror(errno)))")
        }
        CoreTls.setTimeouts(fd: backend, seconds: 600)

        var preamble = Data("OPI2".utf8)
        if let bytes = ipv4Bytes(peer) {
            preamble.append(bytes)
        } else {
            preamble.append(Data([127, 0, 0, 1]))
        }
        var flags: UInt8 = control ? 1 : 0
        if keys != nil { flags |= 2 }
        if controlDelay { flags |= 4 }
        preamble.append(flags)
        if let keys {
            preamble.append(keys.mediaSecret)
            preamble.append(keys.nonce)
        }
        if let peerKey = session.peerPublicKey() {
            preamble.append(peerKey)
        } else {
            preamble.append(Data(repeating: 0, count: 32))
        }
        try CoreTls.writeAll(backend, preamble)

        let channel = CoreTlsChannel(session: session, fd: fd)
        onReady?(channel)
        let state = BridgeStop(client: fd, backend: backend)
        if let timeLimit {
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + timeLimit) {
                log("one-off session with \(peer) reached its time limit")
                state.stop()
            }
        }
        let group = DispatchGroup()
        group.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            defer { group.leave() }
            do {
                while true {
                    let data = try channel.readPlaintext()
                    try CoreTls.writeAll(backend, data)
                }
            } catch {
                // Either side closed.
            }
            state.stop()
        }
        do {
            while true {
                let data = try CoreTls.readSome(backend, max: 64 * 1024)
                try channel.writePlaintext(data)
            }
        } catch {
            // Either side closed.
        }
        state.stop()
        group.wait()
    }

    private func askPairing(_ shown: CoreConfirmation, peer: String) -> CorePairingChoice {
        if autoAcceptPairing {
            log("auto-accepting pairing from \(peer)")
            return typedPairing ? .showOnly : .accept
        }
        print("Pair with \(peer)? code \(shown.groupedDigits)  emblem \(shown.emblemGlyphs)")
        print("Allow? [y/N] ", terminator: "")
        fflush(stdout)
        let semaphore = DispatchSemaphore(value: 0)
        var allowed = false
        DispatchQueue.global().async {
            if let line = readLine(strippingNewline: true) {
                allowed = line.lowercased().hasPrefix("y")
            }
            semaphore.signal()
        }
        if semaphore.wait(timeout: .now() + 120) == .success {
            if !allowed { return .reject }
            return typedPairing ? .showOnly : .accept
        }
        log("pairing prompt timed out")
        return .reject
    }

    private func peerIPv4(_ fd: Int32) -> String? {
        var address = sockaddr_in()
        var length = socklen_t(MemoryLayout<sockaddr_in>.size)
        let result = withUnsafeMutablePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getpeername(fd, $0, &length) }
        }
        guard result == 0 else { return nil }
        var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
        var raw = address.sin_addr
        guard inet_ntop(AF_INET, &raw, &buffer, socklen_t(buffer.count)) != nil else { return nil }
        return String(cString: buffer)
    }

    private func ipv4Bytes(_ text: String) -> Data? {
        var address = in_addr()
        guard inet_pton(AF_INET, text, &address) == 1 else { return nil }
        return withUnsafeBytes(of: &address) { Data($0) }
    }
}

/// Shuts both sockets down once, so the opposite copy loop wakes up.
private final class BridgeStop {
    private let client: Int32
    private let backend: Int32
    private let lock = NSLock()
    private var stopped = false

    init(client: Int32, backend: Int32) {
        self.client = client
        self.backend = backend
    }

    func stop() {
        lock.lock()
        defer { lock.unlock() }
        guard !stopped else { return }
        stopped = true
        shutdown(client, SHUT_RDWR)
        shutdown(backend, SHUT_RDWR)
    }
}
