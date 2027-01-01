import Foundation
import Dispatch
import Darwin
import CryptoKit
import CoreGraphics
import ApplicationServices
import CoreMedia
import CoreVideo
import COYN2
import OynaStreamCore
import ScreenCaptureKit

/// Retains an encoded access unit across the Rust sender-triggered lifetime.
/// The Rust frame owns exactly one Unmanaged strong reference until it calls
/// the release callback.
private final class RetainedFramePayload {
    let data: Data?
    let block: RetainedFrameBlock?

    init(_ buffer: FrameBuffer) {
        switch buffer {
        case .data(let data):
            self.data = data
            block = nil
        case .block(let block):
            data = nil
            self.block = block
        }
    }
}

private let releaseRetainedFramePayload: @convention(c) (UnsafeMutableRawPointer?) -> Void = { context in
    guard let context else { return }
    Unmanaged<RetainedFramePayload>.fromOpaque(context).release()
}

final class StreamStats {
    private let lock = NSLock()
    private var frames = 0
    private var bytes = 0
    private var keyframes = 0
    private var lastReport = Date()
    private var framesAtReport = 0
    private var bytesAtReport = 0

    func record(bytes count: Int, keyframe: Bool) {
        lock.lock()
        frames += 1
        bytes += count
        if keyframe { keyframes += 1 }

        let now = Date()
        let elapsed = now.timeIntervalSince(lastReport)
        if elapsed >= 1.0 {
            let frameDelta = frames - framesAtReport
            let byteDelta = bytes - bytesAtReport
            let fps = Double(frameDelta) / elapsed
            let mbps = Double(byteDelta * 8) / elapsed / 1_000_000
            log(String(format: "stream: %.1f fps, %.1f Mbps, %ld frames, %ld keyframes",
                       fps, mbps, frames, keyframes))
            lastReport = now
            framesAtReport = frames
            bytesAtReport = bytes
        }
        lock.unlock()
    }
}

private func makeListener(port: UInt16, loopback: Bool = false) throws -> Int32 {
    let fd = socket(AF_INET, SOCK_STREAM, 0)
    guard fd >= 0 else {
        throw HostError.network("socket() failed (errno \(errno))")
    }

    var one: Int32 = 1
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, socklen_t(MemoryLayout<Int32>.size))

    var address = sockaddr_in()
    address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    address.sin_family = sa_family_t(AF_INET)
    address.sin_port = port.bigEndian
    address.sin_addr = in_addr(s_addr: loopback ? inet_addr("127.0.0.1") : INADDR_ANY)

    let bindResult = withUnsafePointer(to: &address) { pointer in
        pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockaddrPointer in
            bind(fd, sockaddrPointer, socklen_t(MemoryLayout<sockaddr_in>.size))
        }
    }
    guard bindResult == 0 else {
        let code = errno
        close(fd)
        throw HostError.network("bind(:\(port)) failed (errno \(code))")
    }

    guard listen(fd, 64) == 0 else {
        let code = errno
        close(fd)
        throw HostError.network("listen() failed (errno \(code))")
    }
    return fd
}

private func acceptClient(_ listener: Int32) -> Int32 {
    var address = sockaddr_in()
    var length = socklen_t(MemoryLayout<sockaddr_in>.size)
    return withUnsafeMutablePointer(to: &address) { pointer in
        pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockaddrPointer in
            accept(listener, sockaddrPointer, &length)
        }
    }
}

public func hostMonotonicMicros() -> UInt64 {
    DispatchTime.now().uptimeNanoseconds / 1_000
}

private func peerIPv4(_ fd: Int32) -> String? {
    var address = sockaddr_in()
    var length = socklen_t(MemoryLayout<sockaddr_in>.size)
    let result = withUnsafeMutablePointer(to: &address) { pointer in
        pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockaddrPointer in
            getpeername(fd, sockaddrPointer, &length)
        }
    }
    guard result == 0, address.sin_family == sa_family_t(AF_INET) else {
        return nil
    }
    var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
    var raw = address.sin_addr
    guard inet_ntop(AF_INET, &raw, &buffer, socklen_t(buffer.count)) != nil else {
        return nil
    }
    return String(cString: buffer)
}

/// The paired macOS listener terminates TLS and proxies plaintext to a
/// loopback backend, so `getpeername` reports 127.0.0.1. The bridge prefixes
/// the backend stream with the real client details and, for device sessions,
/// the TLS exporter media keys.
///
/// - `OPIP` + IPv4 (8 bytes): the old long-code bridge, control allowed.
/// - `OYI2` + IPv4 + flags + secret32 + nonce16 (57 bytes): a device session.
struct PeerOverride {
    let address: String?
    let control: Bool
    let controlDelay: Bool
    let mediaSecret: Data?
    let mediaNonce: Data?
    let peerKey: Data?
}

private func readPeerOverride(_ fd: Int32) -> PeerOverride? {
    var magic = [UInt8](repeating: 0, count: 4)
    // The preamble is written by the listener before it hands the socket over,
    // but it can still be in flight when this runs. A short peek returns fewer
    // bytes and the session would silently fall back to the socket peer — which
    // is loopback behind the proxy, so every video datagram would go nowhere.
    let deadline = Date().addingTimeInterval(0.5)
    var peeked = 0
    repeat {
        peeked = magic.withUnsafeMutableBytes { raw -> Int in
            recv(fd, raw.baseAddress, raw.count, MSG_PEEK)
        }
        if peeked == 4 {
            break
        }
        guard peeked >= 0 else {
            log("preamble peek failed (errno \(errno))")
            return nil
        }
        usleep(1_000)
    } while Date() < deadline
    guard peeked == 4 else {
        log("no session preamble on the backend socket; media would go to loopback")
        return nil
    }

    if Data(magic) == Data("OYIP".utf8) {
        guard let consumed = readExact(fd, 8), consumed.count == 8 else { return nil }
        return PeerOverride(address: addressString(consumed.subdata(in: 4..<8)),
                            control: true, controlDelay: false, mediaSecret: nil, mediaNonce: nil, peerKey: nil)
    }
    if Data(magic) == Data("OYI2".utf8) {
        guard let consumed = readExact(fd, 89), consumed.count == 89 else { return nil }
        let flags = consumed[8]
        let keys = flags & 0x02 != 0
        return PeerOverride(
            address: addressString(consumed.subdata(in: 4..<8)),
            control: flags & 0x01 != 0,
            controlDelay: flags & 0x04 != 0,
            mediaSecret: keys ? consumed.subdata(in: 9..<41) : nil,
            mediaNonce: keys ? consumed.subdata(in: 41..<57) : nil,
            peerKey: consumed.subdata(in: 57..<89)
        )
    }
    return nil
}

private func addressString(_ bytes: Data) -> String? {
    guard bytes.count == 4 else { return nil }
    var address = in_addr()
    bytes.withUnsafeBytes { raw in
        withUnsafeMutableBytes(of: &address) { dest in
            dest.copyMemory(from: raw)
        }
    }
    var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
    var rawAddress = address
    guard inet_ntop(AF_INET, &rawAddress, &buffer, socklen_t(buffer.count)) != nil else {
        return nil
    }
    return String(cString: buffer)
}

private func readExact(_ fd: Int32, _ count: Int) -> Data? {
    guard count > 0 else { return Data() }
    var buffer = [UInt8](repeating: 0, count: count)
    var offset = 0
    while offset < count {
        let received = buffer.withUnsafeMutableBytes { raw -> Int in
            Darwin.read(fd, raw.baseAddress!.advanced(by: offset), count - offset)
        }
        if received <= 0 {
            return nil
        }
        offset += received
    }
    return Data(buffer)
}

private func writeAll(_ fd: Int32, _ data: Data) -> Bool {
    let total = data.count
    guard total > 0 else { return true }
    var sent = 0
    return data.withUnsafeBytes { raw -> Bool in
        guard let base = raw.baseAddress else { return false }
        while sent < total {
            let written = Darwin.send(fd, base.advanced(by: sent), total - sent, 0)
            if written <= 0 {
                return false
            }
            sent += written
        }
        return true
    }
}

/// Remote address of a directly connected client, for the consent prompt.
private func peerAddress(_ fd: Int32) -> String {
    var address = sockaddr_in()
    var length = socklen_t(MemoryLayout<sockaddr_in>.size)
    let result = withUnsafeMutablePointer(to: &address) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getpeername(fd, $0, &length) }
    }
    guard result == 0, address.sin_family == sa_family_t(AF_INET) else { return "an unknown device" }
    var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
    var raw = address.sin_addr
    guard inet_ntop(AF_INET, &raw, &buffer, socklen_t(buffer.count)) != nil else {
        return "an unknown device"
    }
    return String(cString: buffer)
}

public final class StreamServer {
    private let options: HostOptions
    private let prompter: HostPrompter
    private let events: HostEvents?
    private let pauseGate: PauseGate
    private let viewerLock = NSLock()
    private var activeViewers = 0
    private var pairedListener: PairedListener?
    private var coreListener: CoreListener?
    private let deviceLock = NSLock()
    private var device: CoreDevice?
    /// The scan offer behind the QR code on the pairing window.
    ///
    /// Held, not created per draw: the offer's secret is what the host verifies
    /// a scanning phone's proof against, so dropping it would make every code
    /// already on screen useless.
    private var scanOffer: ScanOfferHandle?
    private var approvals: ApprovalRelay?
    private let listenerLock = NSLock()
    private var listenerFD: Int32 = -1
    private var shuttingDown = false

    /// - Parameters:
    ///   - prompter: answers pairing and viewer questions; defaults to the
    ///     terminal prompts built from `options`, which is what the CLI uses.
    ///   - events: told when a viewer session starts and ends; the menu-bar app
    ///     draws its banner from these, the CLI passes nil.
    ///   - pauseGate: shared switch that every live session checks per frame.
    public init(options: HostOptions,
                prompter: HostPrompter? = nil,
                events: HostEvents? = nil,
                pauseGate: PauseGate = PauseGate()) {
        self.options = options
        self.prompter = prompter ?? CommandLinePrompter(options: options)
        self.events = events
        self.pauseGate = pauseGate
    }

    /// Whether sharing is paused; the menu bar reads it to pick its title.
    public var paused: Bool { pauseGate.isPaused }

    /// Pauses or resumes every live session without dropping its connection.
    /// Viewers keep the last frame they presented and get a `notice` saying why.
    public func setPaused(_ paused: Bool) {
        pauseGate.set(paused)
        log(paused ? "host paused; viewers keep their last frame" : "host resumed")
    }

    /// This Mac's 32-byte Ed25519 public key, once the identity is open.
    ///
    /// Plan 02 uses it as the key the login-window helper should trust.
    public var publicKey: Data? {
        deviceLock.lock()
        let open = device
        deviceLock.unlock()
        return open.map { Data($0.core.publicKey()) }
    }

    /// This Mac's 32-byte advertising key while the identity is open.
    ///
    /// Secret: it goes only into a trusted-device session and into the
    /// login-window helper (plan 02), never into a log or a TXT record.
    public var advertisingKey: Data? {
        deviceLock.lock()
        let open = device
        deviceLock.unlock()
        return open.map { $0.core.advertisingKey() }
    }

    /// Trusts a device this Mac paired locally, without a network handshake.
    ///
    /// Plan 02: the privileged installer returns the helper's key and the app
    /// records it here, on the same `CoreDevice` the sessions use, so the
    /// trust file has one writer. Asks for the platform unlock.
    public func addLocalSibling(peerKey: Data, name: String) throws {
        deviceLock.lock()
        let open = device
        deviceLock.unlock()
        guard let open else { throw HostError.network("device identity is not open yet") }
        let event = try open.addLocalSibling(peerKey: peerKey, name: name)
        log("trusted \(name) as a local sibling (\(event))")
    }

    /// Opens a two-minute pairing offer so another device can compare a code
    /// now, rather than only at startup via `--pair-device`.
    @discardableResult
    public func openPairingOffer() throws -> Date {
        // `run()` publishes the device from its own thread once the identity
        // store is open, so this is read under the same lock it is written.
        deviceLock.lock()
        let opened = device
        deviceLock.unlock()
        guard let opened else { throw HostError.network("device identity is not open yet") }
        let device = opened
        let expiry = try device.openPairingOffer()
        log("device pairing offer open until \(expiry)")
        return expiry
    }

    /// The QR code for a scan offer, or `nil` when the host cannot make one.
    ///
    /// The code is a second way to pair, beside the six digits: a phone that
    /// scans it proves it holds the offer's secret, so nobody has to compare
    /// anything by eye. A host that cannot draw one still pairs by comparison.
    public func scanOfferQr() -> QrMatrixInfo? {
        deviceLock.lock()
        let opened = device
        deviceLock.unlock()
        guard let opened else { return nil }
        do {
            let offer: ScanOfferHandle
            if let existing = scanOffer {
                offer = existing
            } else {
                offer = try opened.createScanOffer(
                    addresses: localAddresses(port: options.port),
                    baseUrl: nil
                )
                scanOffer = offer
            }
            // The offer rotates every 30 s; a code that has rotated is a code a
            // phone would refuse, so redraw from the current one.
            _ = try? offer.rotateIfDue()
            return try offer.currentQrMatrix()
        } catch {
            log("could not draw a pairing code: \(error)")
            return nil
        }
    }

    /// The addresses a phone could reach this Mac on, as `ip:port`.
    ///
    /// Loopback is dropped: a phone that scanned the code cannot reach it.
    private func localAddresses(port: UInt16) -> [String] {
        var addresses: [String] = []
        var head: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&head) == 0, let first = head else { return addresses }
        defer { freeifaddrs(head) }
        for interface in sequence(first: first, next: { $0.pointee.ifa_next }) {
            guard let address = interface.pointee.ifa_addr,
                  address.pointee.sa_family == UInt8(AF_INET)
            else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            let result = getnameinfo(
                address,
                socklen_t(address.pointee.sa_len),
                &host,
                socklen_t(host.count),
                nil,
                0,
                NI_NUMERICHOST
            )
            guard result == 0 else { continue }
            let ip = String(cString: host)
            guard !ip.hasPrefix("127.") else { continue }
            addresses.append("\(ip):\(port)")
        }
        return addresses.sorted()
    }

    public func run() throws {
        let isPaired = options.pairingKeyFile != nil
        let isDevice = options.deviceDir != nil
        // Plan 13 SEC2: the legacy plaintext listener is gone. A host that
        // cannot authenticate a viewer must not stream at all, so refuse to
        // start rather than bind an open port.
        guard isPaired || isDevice else {
            throw HostError.network(
                "no cryptographic identity: start with --device-dir <path> (recommended) "
                    + "or --pairing-key-file <path>. A plaintext listener is no longer allowed.")
        }
        let listener = try makeListener(port: 0, loopback: true)
        listenerLock.lock()
        listenerFD = listener
        let alreadyStopped = shuttingDown
        listenerLock.unlock()
        if alreadyStopped {
            close(listener)
            return
        }
        var mediaToken: Data?
        if isDevice {
            var address = sockaddr_in()
            var length = socklen_t(MemoryLayout<sockaddr_in>.size)
            let result = withUnsafeMutablePointer(to: &address) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(listener, $0, &length) }
            }
            guard result == 0 else { throw HostError.network("cannot locate private listener") }
            let directory = options.deviceDir.map { URL(fileURLWithPath: $0) }
            let device = try CoreDevice(
                dataDir: directory,
                forceFileKeyStore: options.loginWindow || options.fileKeystore
            )
            deviceLock.lock()
            self.device = device
            deviceLock.unlock()
            let approvals = ApprovalRelay(core: device)
            self.approvals = approvals
            if options.pairDevice {
                let expiry = try device.openPairingOffer()
                log("device pairing offer open until \(expiry)")
            }
            let secure = try CoreListener(
                port: options.port,
                backendPort: UInt16(bigEndian: address.sin_port),
                device: device,
                approvals: approvals,
                autoAcceptPairing: options.acceptPairing,
                acceptOneOff: options.acceptOneOff,
                typedPairing: options.pairTyped,
                prompter: prompter
            )
            coreListener = secure
            secure.start()
            log("trusted-device sessions enabled; identity in \(directory?.path ?? CoreDevice.defaultDirectory().path)")
        }
        if isPaired {
            var address = sockaddr_in()
            var length = socklen_t(MemoryLayout<sockaddr_in>.size)
            let result = withUnsafeMutablePointer(to: &address) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(listener, $0, &length) }
            }
            guard result == 0 else { throw HostError.network("cannot locate private listener") }
            let secure = try PairedListener(port: options.port, backendPort: UInt16(bigEndian: address.sin_port), keyFile: options.pairingKeyFile)
            pairedListener = secure
            secure.start()
            if let keyFile = options.pairingKeyFile {
                if let code = try? String(contentsOfFile: keyFile, encoding: .utf8),
                   let credential = PairingCode.key(from: code), credential.count == 64 {
                    mediaToken = Data(credential.suffix(32))
                }
                log("TLS 1.3 pairing enabled; pairing key stored in \(keyFile)")
            }
        }
        log("Oyna host listening on 0.0.0.0:\(options.port)")
        log("waiting for a client...")

        // Warm the media frameworks only on an authorized desktop.
        // Never block the listener on warmup, capture pixels or prompt here.
        if options.mockStream == nil, !options.loginWindow, CGPreflightScreenCaptureAccess() {
            VideoEncoder.warmUpHardware()
            Task.detached(priority: .utility) {
                _ = try? await ScreenCapturer.mainDisplay()
            }
        }

        while true {
            listenerLock.lock()
            let stopped = shuttingDown
            listenerLock.unlock()
            if stopped { break }
            let clientFD = acceptClient(listener)
            if clientFD < 0 {
                continue
            }

            viewerLock.lock()
            let alreadyBusy = activeViewers >= options.maxViewers
            if !alreadyBusy { activeViewers += 1 }
            viewerLock.unlock()

            if alreadyBusy {
                let ack = encodeHelloAck(status: .busy, codec: 1, width: 0, height: 0,
                                         fps: 0, displayID: 0, pointWidth: 0, pointHeight: 0)
                _ = writeAll(clientFD, encodePacket(type: .helloAck, flags: 0, seq: 0, payload: ack))
                close(clientFD)
                log("rejected client: \(options.maxViewers) viewer(s) already connected")
                continue
            }

            let session = ClientSession(fd: clientFD, options: options, mediaToken: mediaToken, device: device, approvals: self.approvals, prompter: prompter, events: events, pauseGate: pauseGate)
            DispatchQueue.global(qos: .userInitiated).async {
                session.run()
                self.viewerLock.lock()
                self.activeViewers -= 1
                self.viewerLock.unlock()
            }
        }
        coreListener?.stop()
        pairedListener?.stop()
        log("host stopped")
    }

    /// Closes the accept socket so a blocking `run()` returns. Safe to call
    /// from any thread and more than once; the menu-bar app uses it for Stop.
    public func shutdown() {
        listenerLock.lock()
        shuttingDown = true
        let fd = listenerFD
        listenerFD = -1
        listenerLock.unlock()
        if fd >= 0 {
            Darwin.shutdown(fd, SHUT_RDWR)
            close(fd)
        }
        coreListener?.stop()
        pairedListener?.stop()
    }
}

final class ClientSession {
    private let fd: Int32
    /// One number per accepted connection. Sessions overlap when a viewer
    /// reconnects, and without this a delayed line from an old session reads
    /// like a fresh one failing.
    private static let sessionIDLock = NSLock()
    private static var sessionIDSeq: UInt32 = 0
    private let sessionID: UInt32
    private let options: HostOptions
    private let mediaToken: Data?
    private let writeLock = NSLock()
    private let stats = StreamStats()

    private var seq: UInt32 = 0
    private var closed = false
    private var ready = false
    private var capturer: ScreenCapturer?
    /// Measurement-only: dumps the source frame each time capture goes still.
    private var idleDumper: IdleFrameDumper?
    private var encoder: VideoEncoder?
    private var framePacer: FramePacer?
    /// Encodes off the capture queue so ScreenCaptureKit is never blocked by
    /// VideoToolbox. nil when the cadence pacer owns encoding.
    private var encodeGate: EncodeGate?
    private var injector: InputInjector?
    private var udpSender: UnsafeMutableRawPointer?
    private let timingLock = NSLock()
    private var lastTimingSentUs: UInt64 = 0
    private let timingQueue = DispatchQueue(label: "oyna.oyn2.timing", qos: .utility)
    private var lastHello: HelloRequest?
    private var peerOverride: String?
    /// Set from `--view-only` or the consent prompt; input and clipboard are ignored.
    private var viewOnly: Bool
    /// One-off sessions get control only after this instant.
    private var controlAfter: Date?
    // Only visitors have a control deadline. Passing it unlocks input only.
    private var canUseClipboard: Bool { !viewOnly && controlAfter == nil }
    private var canControl: Bool {
        !viewOnly && (controlAfter.map { Date() >= $0 } ?? true)
    }
    private var selectedDisplayID: UInt32 = 0
    /// Negotiated audio encoding; nil while the client has audio off.
    /// Guarded by writeLock.
    private var audioEncoding: AudioEncoding?
    /// Opus state is owned by whichever queue produces audio (the capture
    /// queue, or the replay queue for --mock-stream); only one runs at a time.
    private var opusEncoder: OpusEncoder?
    private var opusEncoderGeneration: UInt64 = 0
    private var audioGeneration: UInt64 = 0
    private var audioStatsLoggedUs: UInt64 = 0
    private var opusBytesSinceLog = 0
    private var replayRunning = false
    private var replayGeneration: UInt64 = 0
    private var replayClip: ReplayClip?
    private let replayQueue = DispatchQueue(label: "oyna.mock.replay", qos: .userInitiated)
    /// Current ABR rung and encoder bitrate; kept so a resolution restart uses
    /// the latest decision instead of the hello defaults.
    private var activeResolutionPercent = 100
    private var activeBitrateKbps = 0
    /// Pointer coordinates remain in the geometry advertised by the last ACK;
    /// an ABR resolution restart must not change the input mapping.
    private var inputFrameSize = CGSize.zero
    private var restartingMedia = false
    private var lastUplinkLog = Date.distantPast
    private var pingCount = 0
    private var loggedClosedWrite = false
    /// Input is injected off the control read loop. Posting a CGEvent costs
    /// hundreds of microseconds; doing it inline behind a 250 Hz drag storm
    /// delayed the next pong (the status bar's RTT read 60-110 ms on a link
    /// whose video transit was 3 ms) and every control message behind it.
    private let inputQueue = DispatchQueue(label: "oyna.input", qos: .userInteractive)
    private let inputLock = NSLock()
    private var inputBacklog: [InputAction] = []
    private var inputScheduled = false
    /// Keyframe requests are logged at most every two seconds, with a count:
    /// the presenter asks up to ten times a second while it is stuck.
    private var keyframeRequests = 0
    private var lastKeyframeLog = Date.distantPast
    /// Device-session bridge details: the exporter keys and whether this
    /// device may inject input.
    private let proxyControl: Bool
    private let proxyMediaSecret: Data?
    private let proxyMediaNonce: Data?
    private let device: CoreDevice?
    private let approvals: ApprovalRelay?
    private let peerKey: Data?
    /// True when the connection arrived through the device layer, which has
    /// already decided what this peer may do (trusted permissions, or an
    /// approved one-off session). Asking again would be the same question
    /// twice, and on a reconnecting viewer it asks on every attempt.
    private let permissionsDecided: Bool
    private let prompter: HostPrompter
    private let events: HostEvents?
    private let pauseGate: PauseGate
    /// Edge-triggers the pause notice so a transition sends one packet rather
    /// than one per dropped frame.
    private var pauseNotice = PauseNotice()
    /// The most recent captured frame and its presentation time, so a stream
    /// that goes quiet after a change can be flushed out of the one-frame
    /// stage on the Windows side (see `scheduleQuietFlush`).
    private let flushLock = NSLock()
    private var lastCapturedBuffer: CVPixelBuffer?
    private var lastCapturedPtsMicros: UInt64 = 0
    private var flushGeneration: UInt64 = 0
    private var lastCaptureAt: UInt64 = 0
    /// The peer name reported to `HostEvents`, and whether it was announced at
    /// all, so a refused or failed handshake never produces a stray "ended".
    private var announcedPeer: String?

    /// An authenticated OYN2 sender reads sealed client NACKs from its UDP
    /// socket, so the client can skip the TCP control stream for repairs.
    private var udpUplinkFlags: UInt8 {
        guard udpSender != nil else { return 0 }
        if proxyMediaNonce != nil { return 0x01 | 0x02 }
        return mediaToken?.count == 32 ? 0x01 : 0
    }

    /// Session-tagged log line. Every line that describes this connection's
    /// fate goes through here so overlapping sessions can be untangled.
    private func slog(_ message: String) {
        log("s#\(sessionID) \(message)")
    }

    private func logUplinkStats(_ sender: UnsafeMutableRawPointer, final: Bool) {
        guard mediaToken?.count == 32 || proxyMediaSecret != nil else { return }
        var accepted: UInt64 = 0
        var rejected: UInt64 = 0
        opv2_sender_uplink_stats(sender, &accepted, &rejected)
        log("OYN2 UDP uplink\(final ? " (session end)" : ""): \(accepted) NACKs accepted, \(rejected) datagrams rejected")
    }

    init(fd: Int32, options: HostOptions, mediaToken: Data?, device: CoreDevice? = nil, approvals: ApprovalRelay? = nil, prompter: HostPrompter? = nil, events: HostEvents? = nil, pauseGate: PauseGate = PauseGate()) {
        Self.sessionIDLock.lock()
        Self.sessionIDSeq += 1
        self.sessionID = Self.sessionIDSeq
        Self.sessionIDLock.unlock()
        self.fd = fd
        self.options = options
        self.mediaToken = mediaToken
        self.approvals = approvals
        self.prompter = prompter ?? CommandLinePrompter(options: options)
        self.events = events
        self.pauseGate = pauseGate
        let override = readPeerOverride(fd)
        self.peerOverride = override?.address
        log("s#\(sessionID) accepted from \(override?.address ?? peerIPv4(fd) ?? "unknown")")
        self.proxyControl = override?.control ?? true
        self.proxyMediaSecret = override?.mediaSecret
        self.proxyMediaNonce = override?.mediaNonce
        self.peerKey = override?.peerKey
        self.permissionsDecided = override?.peerKey?.contains(where: { $0 != 0 }) ?? false
        self.device = device
        self.viewOnly = options.viewOnly || (override != nil && !(override?.control ?? true))
        self.controlAfter = override?.controlDelay == true
            ? Date().addingTimeInterval(10)
            : nil
    }

    func run() {
        configureSocket()
        defer { cleanup() }

        guard let headerData = readExact(fd, packetHeaderSize),
              let header = PacketHeader.parse(headerData),
              header.type == .hello else {
            log("client: expected a hello packet")
            return
        }
        guard header.length <= 4096,
              let helloData = readExact(fd, Int(header.length)),
              let hello = HelloRequest.parse(helloData) else {
            log("client: malformed hello")
            return
        }
        guard hello.version == protocolVersion else {
            log("client: protocol version \(hello.version) is not supported")
            return
        }
        guard let codec = VideoCodec(rawValue: hello.codec) else {
            let ack = encodeHelloAck(status: .unsupported, codec: VideoCodec.h264.rawValue, width: 0, height: 0,
                                     fps: 0, displayID: 0, pointWidth: 0, pointHeight: 0)
            sendPacket(type: .helloAck, flags: 0, payload: ack)
            log("client: requested unknown codec \(hello.codec)")
            return
        }
        if let forced = options.codec, forced != codec {
            let ack = encodeHelloAck(status: .unsupported, codec: forced.rawValue, width: 0, height: 0,
                                     fps: 0, displayID: 0, pointWidth: 0, pointHeight: 0)
            sendPacket(type: .helloAck, flags: 0, payload: ack)
            log("client: requested \(codec.label) but this host is pinned to \(forced.label)")
            return
        }

        if options.requireConsent && !permissionsDecided {
            let peer = peerOverride ?? peerAddress(fd)
            switch prompter.viewerRequest(peer: peer) {
            case .refuse:
                log("host user refused the viewer \(peer)")
                let ack = encodeHelloAck(status: .busy, codec: hello.codec, width: 0, height: 0,
                                         fps: 0, displayID: 0, pointWidth: 0, pointHeight: 0)
                sendPacket(type: .helloAck, flags: 0, payload: ack)
                return
            case .watchOnly:
                viewOnly = true
            case .control:
                break
            }
        }
        if permissionsDecided {
            // Say it out loud in the log: a change in who may control this Mac
            // must be greppable, and "no prompt appeared" is not evidence.
            log("device permissions already decided by the trusted-device list; not asking again (control=\(!viewOnly))")
        }
        if viewOnly {
            log("viewer is watch-only; input and clipboard are ignored")
        } else if let controlAfter {
            log("one-off viewer gets control after \(Int(controlAfter.timeIntervalSinceNow.rounded())) seconds")
        }

        do {
            try startStream(hello: hello)
        } catch {
            log("failed to start stream: \(error)")
            // Never leave the client waiting for a hello ack that will not
            // arrive: tell it which kind of failure this was and let it retry
            // with H.264 when the requested codec is the problem.
            var status = AckStatus.badRequest
            if case HostError.unsupported = error {
                status = .unsupported
            }
            let failure = encodeHelloAck(status: status, codec: hello.codec,
                                         width: 0, height: 0, fps: 0, displayID: 0,
                                         pointWidth: 0, pointHeight: 0)
            sendPacket(type: .helloAck, flags: 0, payload: failure)
            return
        }

        let viewerName = peerOverride ?? peerAddress(fd)
        announcedPeer = viewerName
        events?.sessionStarted(peer: viewerName, canControl: !viewOnly)
        readLoop()
    }

    private func startStream(hello: HelloRequest,
                             resolutionPercent: Int = 100,
                             bitrateOverride: Int? = nil,
                             restart: Bool = false) throws {
        lastHello = hello
        if let path = options.mockStream {
            try startReplay(hello: hello, path: path)
            return
        }
        let startupAt = DispatchTime.now().uptimeNanoseconds
        let display = try selectedDisplay()
        let displayAt = DispatchTime.now().uptimeNanoseconds
        let pointBounds = CGDisplayBounds(display.displayID)
        let pixelWidth = max(2, Int(CGDisplayPixelsWide(display.displayID)))
        let pixelHeight = max(2, Int(CGDisplayPixelsHigh(display.displayID)))
        let requestedFps = min(max(1, Int(hello.fps)), max(1, options.fps))
        var fps = requestedFps

        // A 120 fps capture is only meaningful when the Mac is actually
        // scanning out at 120 Hz. The client opts in with hello flag bit 0;
        // the host operator can still disable the switch with --no-match-refresh.
        if !restart && options.matchRefresh && hello.matchDisplayRefresh {
            let actualRefresh = matchDisplayRefresh(displayID: display.displayID,
                                                    width: pixelWidth,
                                                    height: pixelHeight,
                                                    fps: requestedFps)
            if actualRefresh > 0, Double(requestedFps) > actualRefresh + 0.5 {
                fps = max(1, Int(actualRefresh.rounded()))
                log("display refresh limits the stream to \(fps) fps (requested \(requestedFps))")
            }
        }

        // A zero --max-width/--max-height means "native display"; the client
        // can still ask for something smaller, but never for an upscale.
        let capWidth = options.maxWidth > 0 ? min(options.maxWidth, pixelWidth) : pixelWidth
        let capHeight = options.maxHeight > 0 ? min(options.maxHeight, pixelHeight) : pixelHeight
        let requestedWidth = hello.desiredWidth == 0
            ? capWidth
            : min(Int(hello.desiredWidth), capWidth)
        let requestedHeight = hello.desiredHeight == 0
            ? capHeight
            : min(Int(hello.desiredHeight), capHeight)

        var width = max(2, requestedWidth)
        var height = Int((Double(width) * Double(pixelHeight) / Double(pixelWidth)).rounded())
        if height > requestedHeight {
            height = max(2, requestedHeight)
            width = Int((Double(height) * Double(pixelWidth) / Double(pixelHeight)).rounded())
        }
        width = max(2, width & ~1)
        height = max(2, height & ~1)

        // The ACK advertises this geometry for absolute and relative pointer
        // input. Preserve it across ABR restarts; only the capture/encode size
        // follows the resolution ladder.
        let negotiatedInputSize = CGSize(width: width, height: height)
        if !restart {
            inputFrameSize = negotiatedInputSize
        }

        // Apply the ABR resolution rung after preserving the source aspect
        // ratio. A 720p session therefore steps 1280x720 -> 960x540 -> 640x360.
        let scale = max(50, min(100, resolutionPercent))
        if scale != 100 {
            width = max(2, (width * scale / 100) & ~1)
            height = max(2, (height * scale / 100) & ~1)
        }

        // The viewer negotiates its own rate, but the operator's --bitrate is a
        // hard ceiling so a remote user cannot saturate a constrained link.
        let bitrate = min(min(max(1000, bitrateOverride ?? Int(hello.bitrateKbps)),
                              max(1000, options.bitrateKbps)), 100_000)

        let codec = VideoCodec(rawValue: hello.codec) ?? .h264
        let qualityFactor = hello.qualityPercent.map { Double($0) / 100.0 } ?? options.qualityFactor
        let encoderAt = DispatchTime.now().uptimeNanoseconds
        let encoder: VideoEncoder
        do {
            encoder = try VideoEncoder.create(codec: codec,
                                              width: width,
                                              height: height,
                                              fps: fps,
                                              bitrateKbps: bitrate,
                                              rateControl: options.rateControl,
                                              qualityFactor: qualityFactor)
        } catch {
            // Let the client fall back to H.264 instead of staring at a dead
            // socket when an encoder is unavailable on this machine.
            throw HostError.unsupported("cannot start the \(codec.label) encoder: \(error)")
        }
        self.encoder = encoder
        let preparedAt = DispatchTime.now().uptimeNanoseconds

        let capturer = ScreenCapturer()
        capturer.configure(display: display)
        if !restart {
            // The previous session's last frame is still the current picture
            // when the desktop is still. Handing it to the new capturer is
            // what keeps a reconnect from waiting seconds for ScreenCaptureKit.
            flushLock.lock()
            let previous = lastCapturedBuffer
            let previousPts = lastCapturedPtsMicros
            flushLock.unlock()
            if let previous,
               CVPixelBufferGetWidth(previous) == width,
               CVPixelBufferGetHeight(previous) == height {
                capturer.prime(buffer: previous, ptsMicros: previousPts)
            }
        }
        self.capturer = capturer

        let injector = InputInjector(
            pointSize: pointBounds.size,
            frameSize: inputFrameSize == .zero ? negotiatedInputSize : inputFrameSize,
            origin: pointBounds.origin,
            verbose: options.logInput
        )
        self.injector = injector
        if options.logInput {
            log("input: preflightPostEvent=\(CGPreflightPostEventAccess()) trusted=\(AXIsProcessTrusted()) secure=\(InputInjector.secureEventInputEnabled())")
        }

        // A resolution restart keeps the existing connected UDP socket: the
        // client keeps sending to the port advertised in the original ACK.
        let udpSourcePort: UInt16? = if restart {
            udpSender.map { opv2_sender_local_port($0) }
        } else {
            startUDPSender(hello: hello, bitrate: bitrate)
        }
        let udpActive = udpSourcePort != nil
        // Which key the uplink opener got decides whether a viewer's sealed
        // NACKs authenticate. A mismatch is invisible in the UI (repairs just
        // never happen and the ABR collapses), so say it once per stream.
        // Booleans, not the secrets themselves. // log-ok: presence flags only
        log("OYN2 uplink: sessionKeys=\(proxyMediaSecret != nil) token=\(mediaToken != nil) flags=\(udpUplinkFlags)")
        activeResolutionPercent = scale
        activeBitrateKbps = bitrate

        if options.steadyCadence && fps <= 60 {
            let pacer = FramePacer(fps: fps) { [weak encoder] pixelBuffer, ptsMicros in
                encoder?.encode(pixelBuffer: pixelBuffer,
                                ptsMicros: ptsMicros,
                                captureHostUs: hostMonotonicMicros())
            }
            framePacer = pacer
            encodeGate = nil
            pacer.start()
        } else {
            framePacer = nil
            encodeGate = EncodeGate { [weak encoder] pixelBuffer, ptsMicros, hostMicros in
                encoder?.encode(pixelBuffer: pixelBuffer,
                                ptsMicros: ptsMicros,
                                captureHostUs: hostMicros)
            }
        }
        if let directory = options.dumpFrameOnIdle {
            let dumper = IdleFrameDumper(directory: URL(fileURLWithPath: directory))
            idleDumper = dumper
            log("idle frame dump enabled: \(directory)")
        }
        capturer.onFrame = { [weak self, weak encoder] pixelBuffer, time in
            guard let self else { return }
            self.flushLock.lock()
            self.lastCapturedBuffer = pixelBuffer
            self.lastCapturedPtsMicros = UInt64(max(0, CMTimeGetSeconds(time)) * 1_000_000)
            self.flushGeneration &+= 1
            let generation = self.flushGeneration
            // A burst of changes (dragging, video) produces frames far faster
            // than this; the next frame flushes the previous one by itself.
            // Only a sparse stream — typing, a cursor blink — needs the
            // duplicate.
            let now = hostMonotonicMicros()
            let sparse = self.lastCaptureAt == 0 || now &- self.lastCaptureAt > 80_000
            self.lastCaptureAt = now
            self.flushLock.unlock()
            if sparse {
                self.scheduleQuietFlush(generation: generation)
            }
            self.idleDumper?.note(pixelBuffer, pts: time)
            if let pacer = self.framePacer {
                pacer.submit(pixelBuffer)
                return
            }
            guard encoder != nil else { return }
            let seconds = CMTimeGetSeconds(time)
            let micros: UInt64 = seconds.isFinite && seconds >= 0
                ? UInt64(seconds * 1_000_000)
                : hostMonotonicMicros()
            self.encodeGate?.submit(pixelBuffer,
                                    ptsMicros: micros,
                                    hostMicros: hostMonotonicMicros())
        }
        capturer.onAudio = { [weak self, weak encoder] samples in
            guard let self, let encoder else { return }
            // Audio sample buffers carry raw host-clock time while video PTS is
            // relative to the first encoded frame. Clients schedule both on one
            // playout clock, so audio must use the video timeline or the clock
            // keeps re-anchoring between the two and drops audio as late.
            self.handleAudio(samples) { encoder.streamPts(hostMicros: $0) }
        }

        encoder.onFrame = { [weak self] frame in
            guard let self = self else { return }
            self.framePacer?.noteEncoded()
            if self.isPausedForViewer() { return }
            if self.sendEncoded(frame) {
                self.stats.record(bytes: frame.count, keyframe: frame.keyframe)
            }

        }

        capturer.onError = { [weak self] message in
            self?.slog("capture error: \(message)")
            guard let self = self else { return }
            self.writeLock.lock()
            self.closed = true
            self.writeLock.unlock()
            shutdown(self.fd, SHUT_RDWR)
        }

        let ack = encodeHelloAck(
            status: .ok,
            codec: codec.rawValue,
            width: UInt16(width),
            height: UInt16(height),
            fps: UInt16(fps),
            displayID: display.displayID,
            pointWidth: Float(pointBounds.width),
            pointHeight: Float(pointBounds.height),
            transport: udpActive ? 1 : 0,
            udpSourcePort: udpSourcePort ?? 0,
            uplinkFlags: udpUplinkFlags,
            sessionNonce: proxyMediaNonce
        )

        // ScreenCaptureKit can deliver a complete image well before its
        // start call returns. Let either event acknowledge a new stream.
        // No frame can overtake the ACK, even if both events race.
        let admission = CaptureAdmission()
        let captureAt = DispatchTime.now().uptimeNanoseconds
        let acknowledge = { [weak self] in
            guard let self else { return }
            self.writeLock.lock()
            defer { self.writeLock.unlock() }
            guard !self.closed else { return }
            self.seq &+= 1
            if writeAll(self.fd, encodePacket(type: .helloAck, flags: 0, seq: self.seq, payload: ack)) {
                self.ready = true
                let ackAt = DispatchTime.now().uptimeNanoseconds
                self.slog("oyna_host_startup display_us=\((displayAt - startupAt) / 1000) " +
                          "encoder_us=\((preparedAt - encoderAt) / 1000) " +
                          "capture_to_ack_us=\((ackAt - captureAt) / 1000) " +
                          "total_us=\((ackAt - startupAt) / 1000)")
            } else {
                self.endControlLink("hello ack write failed")
            }
        }
        if !restart {
            capturer.onFirstComplete = { admission.open(acknowledge) }
        }
        do {
            try startCaptureSync(capturer, width: width, height: height, fps: fps, showCursor: options.showCursor)
        } catch {
            if !restart && !admission.cancel() {
                // The client already saw success. A second, negative ACK
                // would be invalid mid-stream. Close the failed capture.
                writeLock.lock()
                endControlLink("capture failed after first picture")
                writeLock.unlock()
            }
            throw error
        }

        guard !restart else {
            // ready stays true across a resolution restart; only the encoder
            // and capture geometry change. The gate is already open, so a
            // requested frame can go out at once.
            encoder.requestKeyframe()
            capturer.requestFrame()
            return
        }

        if admission.open(acknowledge) {
            // A still desktop can start without a complete frame. Ask for
            // the cached image only on this path. Otherwise the encoder is
            // already processing the first complete image as its first IDR.
            encoder.requestKeyframe()
            capturer.requestFrame()
        }
        sendTrustRecords()

        slog("streaming \(width)x\(height) \(codec.label) @ \(fps) fps, \(bitrate) kbps, display \(display.displayID), \(options.rateControl.rawValue), \(udpActive ? "UDP/OYN2" : "TCP/OYN1")")
    }

    /// Sends signed introductions and revocations after the hello ack, off the
    /// session thread on purpose.
    ///
    /// The device store asks for an unlock (Touch ID or a Keychain prompt)
    /// before signing them, and that can wait on a person for a long time.
    /// Called inline it delayed the control reader by the same amount: video
    /// kept flowing over UDP while pings, keyframe requests and feedback went
    /// unanswered, so the viewer showed a picture with `0 ms` latency, gave up
    /// after a few seconds and reconnected — with every new session landing in
    /// the same state (measured 2026-11-02, "streaming" logged 30 s after the
    /// hello ack). Introductions are a convenience; the control link is not.
    private func sendTrustRecords() {
        // The file store answers an unlock without a person; the Keychain store
        // asks for the account password, and a prompt left on the host's screen
        // is not something a remote session can answer (it also blocks the
        // input injection the session would need to click it). So introduce
        // devices only when the owner opted in or the store cannot prompt.
        let canPrompt = options.introduceDevices || options.fileKeystore || options.loginWindow
        guard canPrompt else { return }
        DispatchQueue.global(qos: .utility).async { [weak self] in
            guard let self, let device = self.device,
                  let peerKey = self.peerKey, peerKey.count == 32 else { return }
            let started = Date()
            guard let records = try? device.core.recordsFor(peerKey: peerKey),
                  !records.isEmpty else { return }
            let waited = Int(Date().timeIntervalSince(started) * 1000)
            self.slog("sending \(records.count) signed trust record(s) after \(waited) ms")
            self.writeLock.lock()
            defer { self.writeLock.unlock() }
            for record in records {
                guard !self.closed else { return }
                self.seq &+= 1
                if !writeAll(self.fd, encodePacket(type: .trust, flags: 0, seq: self.seq, payload: record)) {
                    self.endControlLink("trust record write failed")
                    return
                }
            }
        }
    }

    private func readLoop() {
        // One line when this session's control reader stops, with the state that
        // made every later write a no-op. Without it a session that never sent a
        // pong looks identical to one whose client simply stayed quiet.
        defer {
            writeLock.lock()
            let wasClosed = closed
            writeLock.unlock()
            slog("control reader ended (closed=\(wasClosed))")
        }
        while true {
            guard let headerData = readExact(fd, packetHeaderSize),
                  let header = PacketHeader.parse(headerData) else {
                return
            }
            if header.length > 8 * 1024 * 1024 {
                log("client: packet too large (\(header.length) bytes)")
                return
            }
            guard let payload = readExact(fd, Int(header.length)) else {
                return
            }

            switch header.type {
            case .mouse:
                if canControl, let event = MouseEvent.parse(payload) {
                    if options.logInput { log("input: mouse arrived action=\(event.action.rawValue) buttons=\(event.buttons) x=\(event.x) y=\(event.y)") }
                    enqueueInput(.mouse(event))
                    if options.mockStream != nil { log("MOCK MOUSE x=\(event.x) y=\(event.y) buttons=\(event.buttons) action=\(event.action.rawValue) scroll=\(event.scrollX),\(event.scrollY)") }
                }
            case .key:
                if canControl, let event = KeyEvent.parse(payload) {
                    // Presence only (plan 13 rule 8): the key may be a character
                    // of a password typed at the login window.
                    if options.logInput { log("input: key arrived down=\(event.down)") }
                    enqueueInput(.key(event))
                    // Explicit mock-stream diagnostics are the one place input
                    // may be logged (plan 13 rule 8). // log-ok: mock stream only
                    if options.mockStream != nil { log("MOCK KEY down=\(event.down) keysym=\(event.keysym)") }
                }
            case .control:
                if let event = ControlEvent.parse(payload) {
                    handleControl(event)
                }
            case .ping:
                pingCount += 1
                if pingCount % 600 == 1 {
                    log("ping #\(pingCount) received, replying")
                }
                var reader = ByteReader(payload)
                let clientSend = reader.u64() ?? 0
                var writer = ByteWriter()
                writer.u64(clientSend)
                writer.u64(hostMonotonicMicros())
                writer.u64(hostMonotonicMicros())
                sendPacket(type: .pong, flags: 0, payload: writer.data)
            case .nack:
                if let event = NackEvent.parse(payload), let sender = udpSender {
                    event.indices.withUnsafeBufferPointer { buffer in
                        _ = opv2_sender_nack(sender,
                                             event.frameID,
                                             event.fecGroupID,
                                             buffer.baseAddress,
                                             buffer.count)
                    }
                }
            case .feedback:
                if let event = FeedbackEvent.parse(payload), let sender = udpSender {
                    if Date().timeIntervalSince(lastUplinkLog) >= 10 {
                        lastUplinkLog = Date()
                        logUplinkStats(sender, final: false)
                    }
                    var decision = Opv2Decision(target_bitrate_bps: 0,
                                                fec_parity_shards: 0,
                                                changed: 0,
                                                reason: 0,
                                                resolution_percent: 100)
                    let result = opv2_sender_feedback(sender,
                                                      event.receivedPackets,
                                                      event.lostPackets,
                                                      event.nackRequests,
                                                      event.fecRecoveredPackets,
                                                      event.rttMs,
                                                      event.arrivalGapP95Ms,
                                                      event.decodeQueue,
                                                      event.playoutQueue,
                                                      &decision)
                    if result == 0, decision.changed != 0 {
                        let kbps = max(1000, Int(decision.target_bitrate_bps / 1000))
                        activeBitrateKbps = kbps
                        encoder?.setBitrate(kbps: kbps)
                        log("OYN2 ABR: \(kbps) kbps, parity \(decision.fec_parity_shards), resolution \(decision.resolution_percent)%")
                        if decision.reason == 1 {
                            encoder?.requestKeyframe()
                            capturer?.requestFrame()
                        }
                        let targetResolution = Int(decision.resolution_percent)
                        if (50...100).contains(targetResolution),
                           targetResolution != activeResolutionPercent {
                            do {
                                try reconfigureResolution(percent: targetResolution)
                            } catch {
                                sendPacket(type: .notice, flags: 0,
                                           payload: Data("Resolution change failed: \(error)".utf8))
                            }
                        }
                    }
                }
            case .clipboard:
                guard canUseClipboard, payload.count <= 65_536, let text = String(data: payload, encoding: .utf8) else { continue }
                if options.mockStream == nil { HostClipboard.write(text) }
                else { log("MOCK clipboard received bytes=\(payload.count)") }
            case .trust:
                if let device {
                    do {
                        if let event = try device.core.applyRecord(record: payload) {
                            log("applied signed trust record: \(event)")
                        }
                    } catch {
                        log("refused signed trust record: \(error)")
                    }
                }
            case .approval:
                if let approvals {
                    log("approval from the trusted viewer: \(approvals.submit(payload))")
                }
            default:
                break
            }
        }
    }

    private func handleControl(_ event: ControlEvent) {
        switch event.command {
        case .requestKeyframe:
            keyframeRequests += 1
            if Date().timeIntervalSince(lastKeyframeLog) >= 2 {
                log("client requested a keyframe (\(keyframeRequests) since the last report)")
                keyframeRequests = 0
                lastKeyframeLog = Date()
            }
            encoder?.requestKeyframe()
            capturer?.requestFrame()
        case .setBitrate:
            let requested = max(1000, Int(event.value))
            let cap = max(1000, options.bitrateKbps)
            let kbps = min(requested, cap)
            if kbps != requested {
                log("client requested \(requested) kbps; host ceiling is \(cap) kbps")
            }
            activeBitrateKbps = kbps
            encoder?.setBitrate(kbps: kbps)
            if let sender = udpSender {
                _ = opv2_sender_set_bitrate(sender, UInt32(kbps) * 1000)
            }
        case .setFps:
            let requested = min(max(1, Int(event.value)), options.fps)
            if let capturer {
                do { try updateCaptureFpsSync(capturer, fps: requested) }
                catch { sendPacket(type: .notice, flags: 0, payload: Data("Frame rate update failed: \(error)".utf8)) }
            }
            if requested > 60 {
                framePacer?.stop()
                framePacer = nil
            } else {
                framePacer?.setFrameRate(requested)
            }
        case .capabilities:
            sendCapabilities()
        case .audio:
            let encoding = AudioNegotiation.hostEncoding(controlValue: event.value,
                                                         hostEncodesOpus: opusOffered)
            writeLock.lock()
            let changed = audioEncoding != encoding
            audioEncoding = encoding
            if changed { audioGeneration &+= 1 }
            let udp = udpSender != nil
            writeLock.unlock()
            if changed {
                let route = encoding == .opus ? (udp ? " over OYN2 UDP" : " over TCP") : ""
                log("client audio: \(encoding.map { $0.capabilityName } ?? "off")\(route)")
            }
        case .clipboardRead:
            guard canUseClipboard else { return }
            let text = options.mockStream == nil ? HostClipboard.read() : "Oyna mock clipboard"
            sendPacket(type: .clipboard, flags: 0, payload: OYN1Packet.clipboard(text).payload)
        case .selectDisplay:
            guard let hello = lastHello else { return }
            do {
                if options.mockStream == nil {
                    let displays = try availableDisplayList()
                    guard displays.contains(where: { $0.id == event.value }) else { throw HostError.capture("display unavailable") }
                } else if ![1, 2].contains(event.value) { throw HostError.capture("mock display unavailable") }
                stopMedia()
                selectedDisplayID = event.value
                try startStream(hello: hello,
                                 resolutionPercent: activeResolutionPercent,
                                 bitrateOverride: activeBitrateKbps)
            } catch {
                sendPacket(type: .notice, flags: 0, payload: Data("Display switch failed: \(error)".utf8))
            }
        }
    }

    private func selectedDisplay() throws -> SCDisplay {
        if selectedDisplayID == 0 { return try syncMainDisplay() }
        let result = ResultBox<SCDisplay>()
        let semaphore = DispatchSemaphore(value: 0)
        Task {
            do {
                guard let display = try await ScreenCapturer.availableDisplays().first(where: { $0.displayID == selectedDisplayID }) else {
                    throw HostError.capture("selected display is unavailable")
                }
                result.set(.success(display))
            } catch { result.set(.failure(error)) }
            semaphore.signal()
        }
        guard semaphore.wait(timeout: .now() + 10) == .success, let completed = result.get() else {
            throw HostError.capture("display lookup timed out")
        }
        return try completed.get()
    }

    private func availableDisplayList() throws -> [RemoteDisplay] {
        if options.mockStream != nil {
            return [RemoteDisplay(id: 1, name: "Mock primary", width: 1280, height: 720),
                    RemoteDisplay(id: 2, name: "Mock secondary", width: 1280, height: 720)]
        }
        let result = ResultBox<[RemoteDisplay]>()
        let semaphore = DispatchSemaphore(value: 0)
        Task {
            do {
                let displays = try await ScreenCapturer.availableDisplays()
                result.set(.success(displays.map { RemoteDisplay(id: $0.displayID, name: "Display \($0.displayID)",
                    width: Int(CGDisplayPixelsWide($0.displayID)), height: Int(CGDisplayPixelsHigh($0.displayID))) }))
            } catch { result.set(.failure(error)) }
            semaphore.signal()
        }
        guard semaphore.wait(timeout: .now() + 10) == .success, let completed = result.get() else {
            throw HostError.capture("display list timed out")
        }
        return try completed.get()
    }

    private func sendCapabilities() {
        do {
            let features = HostFeatures(audio: true, clipboard: canUseClipboard, displays: try availableDisplayList(),
                                        frameRateControl: options.mockStream == nil, heartbeat: true,
                                        audioCodecs: opusOffered ? ["pcm", "opus"] : ["pcm"])
            sendPacket(type: .capabilities, flags: 0, payload: try JSONEncoder().encode(features))
        } catch { log("capabilities unavailable: \(error)") }
    }

    private func startReplay(hello: HelloRequest, path: String) throws {
        let clip = try replayClip ?? ReplayClip(path: path)
        replayClip = clip
        let fps = min(max(1, Int(hello.fps)), options.fps)
        let udpSourcePort = startUDPSender(hello: hello, bitrate: min(Int(hello.bitrateKbps), options.bitrateKbps))
        let udpActive = udpSourcePort != nil
        let ack = encodeHelloAck(status: .ok, codec: hello.codec, width: 1280, height: 720,
            fps: UInt16(fps), displayID: selectedDisplayID == 0 ? 1 : selectedDisplayID, pointWidth: 1280, pointHeight: 720,
            transport: udpActive ? 1 : 0, udpSourcePort: udpSourcePort ?? 0,
            uplinkFlags: udpUplinkFlags, sessionNonce: proxyMediaNonce)
        sendPacket(type: .helloAck, flags: 0, payload: ack)
        writeLock.lock()
        ready = true
        replayRunning = true
        replayGeneration &+= 1
        let generation = replayGeneration
        writeLock.unlock()
        replayQueue.async { [weak self] in
            var index = 0
            var pts: UInt64 = 0
            var deadline = ProcessInfo.processInfo.systemUptime
            while let self {
                self.writeLock.lock()
                let running = self.replayRunning && !self.closed && self.replayGeneration == generation
                self.writeLock.unlock()
                guard running else { return }
                let frame = clip.frames[index % clip.frames.count]
                self.sendEncoded(VideoFrame(ptsMicros: pts, captureHostUs: hostMonotonicMicros(), keyframe: frame.0, data: frame.1))
                self.handleAudio(Self.mockAudio(pts: pts, frames: 48_000 / fps)) { $0 }
                pts += UInt64(1_000_000 / fps)
                index += 1
                deadline += 1 / Double(fps)
                let delay = deadline - ProcessInfo.processInfo.systemUptime
                if delay > 0 { Thread.sleep(forTimeInterval: delay) }
                else if delay < -0.5 { deadline = ProcessInfo.processInfo.systemUptime }
            }
        }
    }

    private func startUDPSender(hello: HelloRequest, bitrate: Int) -> UInt16? {
        guard hello.useUdp, let port = hello.udpPort,
              let session = hello.udpSession, port != 0 else { return nil }
        let observedPeer = peerIPv4(fd)
        guard let peer = peerOverride ?? observedPeer else { return nil }
        // Never stream into loopback: inside the backend every proxied session
        // looks local, so a missing preamble means the address is unknown, not
        // that the client is on this Mac. Sending there freezes the picture
        // while the host still logs a healthy frame rate.
        if peerOverride == nil, peer.hasPrefix("127.") || peer == "::1" {
            log("refusing to send video to \(peer): no session preamble, client address unknown")
            return nil
        }
        if let secret = proxyMediaSecret, let nonce = proxyMediaNonce,
           secret.count == 32, nonce.count == 16 {
            udpSender = secret.withUnsafeBytes { secretBytes in
                nonce.withUnsafeBytes { nonceBytes in
                    peer.withCString { peerPointer in
                        opv2_sender_new_authenticated_session(
                            session, peerPointer, port, UInt32(max(1000, bitrate)) * 1000,
                            10, 2, 8,
                            secretBytes.bindMemory(to: UInt8.self).baseAddress, 32,
                            nonceBytes.bindMemory(to: UInt8.self).baseAddress, 16)
                    }
                }
            }
        } else if let mediaToken, mediaToken.count == 32 {
            udpSender = mediaToken.withUnsafeBytes { token in
                peer.withCString { peerPointer in
                    opv2_sender_new_authenticated(
                        session, peerPointer, port, UInt32(max(1000, bitrate)) * 1000,
                        10, 2, 8,
                        token.bindMemory(to: UInt8.self).baseAddress, 32)
                }
            }
        } else {
            udpSender = peer.withCString {
                opv2_sender_new(session, $0, port, UInt32(max(1000, bitrate)) * 1000, 10, 2, 8)
            }
        }
        guard let sender = udpSender else {
            log("OYN2 UDP sender could not start; using TCP")
            return nil
        }
        let localPort = opv2_sender_local_port(sender)
        let keyed = mediaToken != nil || proxyMediaSecret != nil
        log("OYN2 UDP sender ready for \(peer):\(port) local:\(localPort)\(keyed ? " (AES-GCM)" : "")")
        return localPort
    }

    /// Opus is offered when this Mac can encode it and the operator allows it.
    private var opusOffered: Bool { !options.disableOpus && OpusEncoder.isAvailable }

    /// Sends one captured audio buffer in the negotiated encoding.
    ///
    /// `rebase` maps a host-clock PTS onto the video timeline (nil until the
    /// first video frame sets the base). Opus leaves on the OYN2 sender when
    /// UDP is active, sealed with the session's AES-GCM key when paired, and
    /// otherwise as OYN1 type 13 on the reliable connection. Runs on the
    /// capture (or replay) queue.
    private func handleAudio(_ samples: AudioSamples, rebase: (UInt64) -> UInt64?) {
        writeLock.lock()
        let encoding = (ready && !closed) ? audioEncoding : nil
        let generation = audioGeneration
        let sender = udpSender
        writeLock.unlock()
        guard let encoding else {
            opusEncoder = nil
            return
        }
        switch encoding {
        case .pcm:
            if let pts = rebase(samples.ptsMicros) {
                sendPacket(type: .audio, flags: 0, payload: AudioCapture.pcmPayload(samples, ptsMicros: pts))
            }
        case .opus:
            if opusEncoder == nil || opusEncoderGeneration != generation {
                opusEncoder = OpusEncoder(bitrate: UInt32(options.audioBitrateKbps * 1000))
                opusEncoderGeneration = generation
                if let sender {
                    _ = opv2_sender_set_audio_redundancy(sender, UInt8(options.audioRedundancy))
                }
            }
            guard let opusEncoder else { return }
            for (hostPts, packet) in opusEncoder.encode(samples) {
                guard let pts = rebase(hostPts) else { continue }
                opusBytesSinceLog += packet.count
                if let sender {
                    let result = packet.withUnsafeBytes { raw -> Int32 in
                        guard let base = raw.bindMemory(to: UInt8.self).baseAddress else { return -1 }
                        return opv2_sender_send_audio(sender, base, packet.count, pts,
                                                      OpusEncoder.sampleRate, OpusEncoder.channels,
                                                      UInt32(OpusEncoder.frameMicros))
                    }
                    if result != 0 { log("OYN2 audio send failed (code \(result))") }
                } else {
                    sendPacket(type: .audio, flags: 0,
                               payload: OpusAudioPacket(ptsMicroseconds: pts, frames: [packet]).payload)
                }
            }
            logAudioStats(sender: sender)
        }
    }

    private func logAudioStats(sender: UnsafeMutableRawPointer?) {
        let now = hostMonotonicMicros()
        if audioStatsLoggedUs == 0 { audioStatsLoggedUs = now; return }
        let elapsed = now &- audioStatsLoggedUs
        guard elapsed >= 10_000_000 else { return }
        var sent: UInt64 = 0
        var repaired: UInt64 = 0
        if let sender { opv2_sender_get_audio_stats(sender, &sent, &repaired) }
        log("opus audio \(opusBytesSinceLog * 8 / Int(max(1, elapsed / 1_000))) kbps"
            + (sender == nil ? " (TCP)" : ", udp datagrams=\(sent) repairs=\(repaired)"))
        opusBytesSinceLog = 0
        audioStatsLoggedUs = now
    }

    private static func mockAudio(pts: UInt64, frames: Int) -> AudioSamples {
        var interleaved = [Float](repeating: 0, count: frames * 2)
        for frame in 0..<frames {
            let value = Float(sin((Double(pts) / 1_000_000 + Double(frame) / 48_000) * 440 * 2 * .pi) * 2000 / 32767)
            interleaved[frame * 2] = value
            interleaved[frame * 2 + 1] = value
        }
        return AudioSamples(ptsMicros: pts, interleaved: interleaved)
    }

    /// Tears down capture/encode/input while preserving the control and UDP
    /// sockets. Used by the ABR resolution ladder.
    private func stopVideoOnly() {
        framePacer?.stop()
        framePacer = nil
        encodeGate?.stop()
        encodeGate = nil
        capturer?.onFrame = nil
        capturer?.onAudio = nil
        capturer?.onError = nil
        if let capturer { stopCaptureSync(capturer) }
        capturer = nil
        encoder?.onFrame = nil
        encoder?.invalidate()
        encoder = nil
        injector?.releaseAll()
        injector = nil
    }

    private func reconfigureResolution(percent: Int) throws {
        guard options.mockStream == nil, !restartingMedia, let hello = lastHello else { return }
        let target = max(50, min(100, percent))
        guard target != activeResolutionPercent else { return }
        restartingMedia = true
        defer { restartingMedia = false }
        let previous = activeResolutionPercent
        log("ABR resolution \(previous)% -> \(target)%")
        stopVideoOnly()
        do {
            try startStream(hello: hello, resolutionPercent: target,
                            bitrateOverride: activeBitrateKbps, restart: true)
            encoder?.requestKeyframe()
            capturer?.requestFrame()
        } catch {
            log("resolution restart failed: \(error); restoring \(previous)%")
            try? startStream(hello: hello, resolutionPercent: previous,
                             bitrateOverride: activeBitrateKbps, restart: true)
            encoder?.requestKeyframe()
            capturer?.requestFrame()
            throw error
        }
    }

    private func stopMedia() {
        writeLock.lock()
        ready = false
        replayRunning = false
        replayGeneration &+= 1
        writeLock.unlock()
        // Drain the old replay worker before releasing its Rust sender.
        replayQueue.sync {}
        framePacer?.stop()
        framePacer = nil
        encodeGate?.stop()
        encodeGate = nil
        capturer?.onFrame = nil
        capturer?.onAudio = nil
        capturer?.onError = nil
        if let capturer { stopCaptureSync(capturer) }
        capturer = nil
        encoder?.onFrame = nil
        encoder?.invalidate()
        encoder = nil
        injector?.releaseAll()
        injector = nil
        if let sender = udpSender {
            var stats = Opv2SenderStats()
            opv2_sender_get_stats(sender, &stats)
            slog("OYN2 sender stats at session end frames_sent=\(stats.frames_sent) packets_sent=\(stats.packets_sent) bytes_sent=\(stats.bytes_sent) dropped_frames=\(stats.dropped_frames) dropped_packets=\(stats.dropped_packets) retransmits=\(stats.retransmits) send_errors=\(stats.send_errors)")
            logUplinkStats(sender, final: true)
            opv2_sender_free(sender)
            udpSender = nil
        }
    }

    @discardableResult
    private func sendEncoded(_ frame: VideoFrame) -> Bool {
        guard let sender = udpSender else {
            return sendVideo(frame)
        }
        let pts = UInt32(truncatingIfNeeded: frame.ptsMicros)
        let sendHostUs = hostMonotonicMicros()
        let retained = RetainedFramePayload(frame.buffer)
        let context = Unmanaged.passRetained(retained).toOpaque()
        let result: Int32
        if let block = retained.block {
            result = opv2_sender_send_frame_borrowed(sender,
                                                     block.pointer,
                                                     block.length,
                                                     pts,
                                                     frame.keyframe ? 1 : 0,
                                                     context,
                                                     releaseRetainedFramePayload)
        } else if let data = retained.data {
            result = data.withUnsafeBytes { raw -> Int32 in
                guard let base = raw.bindMemory(to: UInt8.self).baseAddress else {
                    releaseRetainedFramePayload(context)
                    return -1
                }
                return opv2_sender_send_frame_borrowed(sender,
                                                       base,
                                                       data.count,
                                                       pts,
                                                       frame.keyframe ? 1 : 0,
                                                       context,
                                                       releaseRetainedFramePayload)
            }
        } else {
            releaseRetainedFramePayload(context)
            return false
        }
        if result == 1 {
            // The network is behind. The transport refuses frames until the next
            // keyframe, so that no growing queue adds delay.
            encoder?.requestKeyframe()
            return false
        }
        if result != 0 {
            log("OYN2 UDP send failed (code \(result))")
            return false
        }
        maybeSendTiming(frame: frame, sendHostUs: sendHostUs)
        return true
    }

    private func maybeSendTiming(frame: VideoFrame, sendHostUs: UInt64) {
        // Capture starts before the hello ACK is written. Never let a timing
        // packet overtake that ACK on the TCP stream, or the client will read
        // the timing packet as its handshake reply.
        writeLock.lock()
        let canSend = ready && !closed
        writeLock.unlock()
        guard canSend else { return }

        timingLock.lock()
        let due = lastTimingSentUs == 0 || sendHostUs &- lastTimingSentUs >= 500_000
        if due {
            lastTimingSentUs = sendHostUs
        }
        timingLock.unlock()
        guard due else { return }

        let encodeUs = sendHostUs >= frame.captureHostUs
            ? sendHostUs - frame.captureHostUs
            : 0
        var writer = ByteWriter()
        writer.u32(UInt32(truncatingIfNeeded: frame.ptsMicros))
        writer.u64(frame.captureHostUs)
        writer.u64(sendHostUs)
        writer.u32(UInt32(clamping: encodeUs))
        let payload = writer.data
        timingQueue.async { [weak self] in
            self?.sendPacket(type: .timing, flags: 0, payload: payload)
        }
    }

    @discardableResult
    private func sendVideo(_ frame: VideoFrame) -> Bool {
        writeLock.lock()
        defer { writeLock.unlock() }
        guard ready, !closed else { return false }
        seq &+= 1
        let packet = frame.encode(type: .video, seq: seq)
        if !writeAll(fd, packet) {
            endControlLink("video frame write failed")
            return false
        }
        return true
    }

    /// One queued injection. Keys and buttons keep strict order; two adjacent
    /// moves collapse to the newest position, so a fast drag cannot build a
    /// backlog of stale cursor positions.
    private enum InputAction {
        case mouse(MouseEvent)
        case key(KeyEvent)
    }

    private func enqueueInput(_ action: InputAction) {
        inputLock.lock()
        if case .mouse(let event) = action, event.action == .move,
           case .mouse(let previous)? = inputBacklog.last, previous.action == .move {
            inputBacklog[inputBacklog.count - 1] = action
        } else if inputBacklog.count < 512 {
            inputBacklog.append(action)
        }
        let start = !inputScheduled
        inputScheduled = true
        inputLock.unlock()
        if start {
            inputQueue.async { [weak self] in self?.drainInput() }
        }
    }

    private func drainInput() {
        while true {
            inputLock.lock()
            guard !inputBacklog.isEmpty else {
                inputScheduled = false
                inputLock.unlock()
                return
            }
            guard let injector else {
                let dropped = inputBacklog.count
                inputBacklog.removeAll(keepingCapacity: true)
                inputScheduled = false
                inputLock.unlock()
                if options.logInput { log("input: dropped \(dropped) event(s); no injector yet") }
                return
            }
            let action = inputBacklog.removeFirst()
            inputLock.unlock()
            switch action {
            case .mouse(let event): injector.postMouse(event)
            case .key(let event): injector.postKey(event)
            }
        }
    }

    /// Sends one duplicate frame when a change is the last one for a while.
    ///
    /// ScreenCaptureKit delivers a frame only when the screen changes, and the
    /// Windows side keeps one frame in its decode/present stage. A burst ends
    /// with its final frame held, so the last letter of a word — or the space
    /// after it — is not shown until the next change (a mouse move, or the next
    /// key). One duplicate 20 ms later pushes the held frame out. During
    /// continuous motion the next capture invalidates the check, so this costs
    /// nothing while dragging.
    ///
    /// Armed from a capture, never from an emission: a flush emits a frame but
    /// captures nothing, so it cannot chain another flush.
    private func scheduleQuietFlush(generation: UInt64) {
        guard encodeGate != nil else { return }
        DispatchQueue.global(qos: .userInteractive).asyncAfter(deadline: .now() + 0.020) { [weak self] in
            guard let self else { return }
            self.flushLock.lock()
            guard self.flushGeneration == generation,
                  let buffer = self.lastCapturedBuffer else {
                self.flushLock.unlock()
                return
            }
            let pts = self.lastCapturedPtsMicros &+ 1_000
            self.flushLock.unlock()
            if self.isPausedForViewer() { return }
            self.encodeGate?.submit(buffer, ptsMicros: pts, hostMicros: hostMonotonicMicros())
        }
    }

    /// Ends the session when the control link fails. Video travels over UDP and
    /// keeps flowing if the socket is left open, so a session that ignored this
    /// would look healthy while pings, keyframe requests and receiver feedback
    /// were all dropped — and it could never recover from a lost reference
    /// frame. Ending it lets the viewer reconnect onto a working link.
    /// Caller holds `writeLock`.
    private func endControlLink(_ why: String) {
        guard !closed else { return }
        closed = true
        slog("control link failed (\(why)); ending the session")
        shutdown(fd, SHUT_RDWR)
    }

    private func sendPacket(type: PacketType, flags: UInt8, payload: Data) {
        writeLock.lock()
        defer { writeLock.unlock() }
        guard !closed else {
            // A single failed write used to silence every later control packet
            // while video kept flowing over UDP, so the client looked connected
            // and measured no latency at all. Say it once.
            if !loggedClosedWrite {
                loggedClosedWrite = true
                slog("control link is closed; dropping \(type) packets")
            }
            return
        }
        seq &+= 1
        let packet = encodePacket(type: type, flags: flags, seq: seq, payload: payload)
        if !writeAll(fd, packet) {
            // Video keeps flowing over UDP when this fails, so a session that
            // stayed up would look healthy while pings, keyframe requests and
            // feedback were all silently dropped — and it could never recover
            // from a lost reference frame. End it so the viewer reconnects onto
            // a connection whose control link actually works.
            endControlLink("\(type) write failed, errno \(errno)")
        }
    }

    private func configureSocket() {
        var one: Int32 = 1
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, socklen_t(MemoryLayout<Int32>.size))
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))

        var timeout = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
    }

    private func cleanup() {
        slog("cleanup begins (closed=\(closed))")
        stopMedia()
        encodeGate?.stop()
        encodeGate = nil
        capturer?.onFrame = nil
        capturer?.onError = nil
        encoder?.onFrame = nil
        injector?.releaseAll()

        if let sender = udpSender {
            var stats = Opv2SenderStats()
            opv2_sender_get_stats(sender, &stats)
            slog("OYN2 sender stats at session end frames_sent=\(stats.frames_sent) packets_sent=\(stats.packets_sent) bytes_sent=\(stats.bytes_sent) dropped_frames=\(stats.dropped_frames) dropped_packets=\(stats.dropped_packets) retransmits=\(stats.retransmits) send_errors=\(stats.send_errors)")
            logUplinkStats(sender, final: true)
            opv2_sender_free(sender)
            udpSender = nil
        }

        if let capturer {
            stopCaptureSync(capturer)
        }
        encoder?.invalidate()

        writeLock.lock()
        let wasClosed = closed
        closed = true
        writeLock.unlock()

        close(fd)
        slog("client disconnected (closed on entry=\(wasClosed))")
        if let announcedPeer {
            events?.sessionEnded(peer: announcedPeer)
            self.announcedPeer = nil
        }
    }

    /// True while the host has paused sharing. Sends one `notice` per
    /// transition so the viewer can show "paused by the host" instead of
    /// silently freezing.
    private func isPausedForViewer() -> Bool {
        let paused = pauseGate.isPaused
        // The hello ack must be the first packet a viewer sees. A frame can be
        // encoded while `startCaptureSync` is still running, and sending the
        // initial "Sharing resumed" notice from that callback put 15 bytes in
        // front of the handshake. A strict client then rejects the connection
        // with "host did not acknowledge hello" and retries forever (measured
        // on the Honor, plan 01 A5 rig check).
        writeLock.lock()
        let canAnnounce = ready && !closed
        writeLock.unlock()
        guard canAnnounce else { return paused }
        guard pauseNotice.shouldAnnounce(paused) else { return paused }
        sendPacket(type: .notice, flags: 0,
                   payload: Data((paused ? "Sharing paused by the host" : "Sharing resumed").utf8))
        return paused
    }
}
