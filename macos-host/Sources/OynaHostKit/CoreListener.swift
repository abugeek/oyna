import Darwin
import Foundation
import OynaStreamCore

/// Answers one pairing confirmation through the prompter seam. The pairing
/// call site does nothing else, so the seam can be tested without TLS.
func pairingChoice(_ prompter: HostPrompter, _ shown: CoreConfirmation, peer: String) -> CorePairingChoice {
    prompter.pairRequest(shown, peer: peer)
}

/// Terminates the core's mutual TLS on the public port and proxies plaintext to
/// the loopback backend, exactly like the old pinned-code listener did.
///
/// The proxy passes the exporter media keys to the backend in the `OYI2`
/// preamble so OYN2 stays encrypted per session, and the device's control
/// permission so a view-only device cannot inject input.
final class CoreListener {
    private let port: UInt16
    private let backendPort: UInt16
    private let device: CoreDevice
    private let approvals: ApprovalRelay
    private let acceptOneOff: Bool
    private let prompter: HostPrompter
    private let queue = DispatchQueue(label: "oyna.core.listener")
    private var listenFD: Int32 = -1
    private var running = true

    init(
        port: UInt16,
        backendPort: UInt16,
        device: CoreDevice,
        approvals: ApprovalRelay,
        autoAcceptPairing: Bool,
        acceptOneOff: Bool = false,
        typedPairing: Bool = false,
        prompter: HostPrompter? = nil
    ) throws {
        self.port = port
        self.backendPort = backendPort
        self.device = device
        self.approvals = approvals
        self.acceptOneOff = acceptOneOff
        self.prompter = prompter ?? CommandLinePrompter(
            autoAcceptPairing: autoAcceptPairing,
            typedPairing: typedPairing,
            autoAcceptOneOff: acceptOneOff
        )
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
        // A reconnect storm fills a small backlog and the kernel then answers
        // new attempts with RST, which the client reports as "actively
        // refused" while this listener is perfectly healthy. Absorb the burst.
        guard bound == 0, listen(fd, 64) == 0 else {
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
                try CoreTls.pairServer(session: session, fd: fd, core: device) { shown in
                    pairingChoice(prompter, shown, peer: shown.peerName ?? peer)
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
                    // --accept-one-off keeps the rig flag at the prompter, so
                    // the app and the CLI answer one-off requests the same way.
                    let decision = prompter.viewerRequest(peer: peer)
                    guard decision != .refuse else {
                        log("one-off access from \(peer) was refused at this Mac")
                        return
                    }
                    mayControl = decision == .control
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
            let stored = device.device(forKey: key)
            let oncePeer = stored == nil
                ? (try? device.core.onceDevices())?.first { $0.publicKey == key }
                : nil
            guard let peerDevice = stored ?? oncePeer else {
                log("refusing unknown device \(peer)")
                return
            }
            let isOnce = stored == nil
            var onceDuration: TimeInterval?
            if isOnce {
                guard let seconds = try? device.core.beginOnce(publicKey: key) else {
                    log("one-time pairing from \(peer) has already expired")
                    return
                }
                onceDuration = TimeInterval(seconds)
            }
            defer {
                if isOnce {
                    try? device.core.endOnce(publicKey: key)
                }
            }
            guard device.allows(key, view: true, control: false) else {
                log("device \(deviceTag(peerDevice.publicKey)) at \(peer) has no view permission")
                return
            }
            let control = device.allows(key, view: false, control: true)
            log("\(isOnce ? "one-time" : "trusted") device \(deviceTag(peerDevice.publicKey)) at \(peer) connected (control=\(control))")
            let keys = try? session.sessionKeys()
            var sink: UUID?
            try bridge(
                session: session,
                fd: fd,
                peer: peer,
                control: control,
                keys: keys,
                controlDelay: isOnce,
                timeLimit: onceDuration,
                onReady: isOnce ? nil : { [weak self] writer in
                    guard self != nil else { return }
                    sink = self?.approvals.register { request in
                        let packet = encodePacket(
                            type: .approvalRequest,
                            flags: 0,
                            seq: 0,
                            payload: request
                        )
                        writer.send(packet)
                    }
                    if let pending = self?.approvals.currentRequest() {
                        let packet = encodePacket(
                            type: .approvalRequest,
                            flags: 0,
                            seq: 0,
                            payload: pending
                        )
                        writer.send(packet)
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
        onReady: ((PacketGate) -> Void)? = nil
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

        var preamble = Data("OYI2".utf8)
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
        let gate = PacketGate { data in try channel.writePlaintext(data) }
        onReady?(gate)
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
                // Either side closed. Say which direction: a bridge that dies
                // while the backend keeps streaming over UDP leaves a session
                // with video and no control at all.
                log("bridge closed (client to backend): \(error)")
            }
            state.stop()
        }
        do {
            while true {
                let data = try CoreTls.readSome(backend, max: 64 * 1024)
                try gate.writeBackend(data)
            }
        } catch {
            log("bridge closed (backend to client): \(error)")
        }
        state.stop()
        group.wait()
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
        // A bare address, never `ip:port`: this string is also written into the
        // OYI2 preamble, where only four bytes fit. A port here made
        // `ipv4Bytes` fail, the preamble fell back to 127.0.0.1, and the host
        // streamed every video datagram into loopback — a healthy-looking host
        // and a frozen client.
        return String(cString: buffer)
    }

    private func ipv4Bytes(_ text: String) -> Data? {
        var address = in_addr()
        guard inet_pton(AF_INET, text, &address) == 1 else { return nil }
        return withUnsafeBytes(of: &address) { Data($0) }
    }
}

/// Keeps relay packets behind the backend's first OYN1 frame.
///
/// The backend answers the viewer's hello with the first OYN1 frame on the
/// stream. Relay packets (a pending approval request) are created on another
/// thread and can be ready before that hello ack, so they wait here until the
/// first complete backend frame has been forwarded. Holding the lock across
/// both writes also keeps a relay packet from landing inside a backend frame.
final class PacketGate {
    private let output: (Data) throws -> Void
    private let lock = NSLock()
    private var ready = false
    private var preReady = Data()
    private var queued: [Data] = []

    init(output: @escaping (Data) throws -> Void) {
        self.output = output
    }

    /// Forwards bytes the backend produced. The first complete OYN1 frame opens
    /// the gate and flushes anything the relay queued behind it.
    func writeBackend(_ data: Data) throws {
        lock.lock()
        defer { lock.unlock() }
        guard !ready else {
            try output(data)
            return
        }
        preReady.append(data)
        guard let frameLength = Self.firstFrameLength(preReady) else {
            // Nothing reaches the client until the first complete OYN1 frame
            // opens the gate; a backend that speaks a different framing would
            // leave a session that sends video and no control at all.
            if preReady.count > 256 * 1024 {
                log("bridge gate still closed after \(preReady.count) bytes; first four: \(Self.magic(of: preReady))")
                preReady.removeAll(keepingCapacity: true)
            }
            return
        }
        log("bridge gate open (\(preReady.count) bytes buffered)")
        try output(preReady.prefix(frameLength))
        if preReady.count > frameLength {
            // More than the ack arrived in one read; it belongs after the gate.
            try output(Data(preReady.dropFirst(frameLength)))
        }
        ready = true
        preReady.removeAll(keepingCapacity: false)
        let waiting = queued
        queued.removeAll(keepingCapacity: false)
        for packet in waiting {
            try? output(packet)
        }
    }

    /// Sends a packet the relay injected, or queues it until the ack is out.
    func send(_ data: Data) {
        lock.lock()
        defer { lock.unlock() }
        guard ready else {
            queued.append(data)
            return
        }
        try? output(data)
    }

    /// The first four bytes, for a diagnostic when the gate never opens.
    static func magic(of bytes: Data) -> String {
        let head = bytes.prefix(4)
        return head.map { String(format: "%02x", $0) }.joined(separator: " ")
    }

    /// Length of the first complete OYN1 frame in `bytes`, if it is all there.
    static func firstFrameLength(_ bytes: Data) -> Int? {
        guard bytes.count >= 16 else { return nil }
        let start = bytes.startIndex
        guard bytes[start..<start + 4].elementsEqual("OYN1".utf8) else { return nil }
        let length = bytes[start + 12..<start + 16].reduce(0) { ($0 << 8) | Int($1) }
        guard length <= 16 * 1024 * 1024 else { return nil }
        let total = 16 + length
        return bytes.count >= total ? total : nil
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
