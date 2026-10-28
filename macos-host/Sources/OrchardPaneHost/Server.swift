import Foundation
import Dispatch
import Darwin
import CoreGraphics
import CoreMedia
import CoreVideo
import COPV2
import OrchardStreamCore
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

    guard listen(fd, 4) == 0 else {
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

func hostMonotonicMicros() -> UInt64 {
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
/// loopback backend, so `getpeername` reports 127.0.0.1. The bridge prefixes the
/// backend stream with the real client's IPv4 address, and for a pairing v2
/// enrolment also the accepted 32-byte token:
///
///     OPI2 ‖ ipv4[4] ‖ token[32]      (40 bytes, current bridge)
///     OPIP ‖ ipv4[4]                  (8 bytes, legacy bridge)
///
/// Anything else is a direct connection and must not be consumed.
private struct BridgePreamble {
    let peer: String?
    let token: Data?
}

private func readBridgePreamble(_ fd: Int32) -> BridgePreamble {
    var magic = [UInt8](repeating: 0, count: 4)
    let peeked = magic.withUnsafeMutableBytes { raw -> Int in
        recv(fd, raw.baseAddress, raw.count, MSG_PEEK | MSG_WAITALL)
    }
    guard peeked == 4 else { return BridgePreamble(peer: nil, token: nil) }
    let kind = Data(magic)
    let length = kind == Data("OPI2".utf8) ? 40 : 8
    guard kind == Data("OPI2".utf8) || kind == Data("OPIP".utf8) else {
        return BridgePreamble(peer: nil, token: nil)
    }
    guard let consumed = readExact(fd, length), consumed.count == length else {
        return BridgePreamble(peer: nil, token: nil)
    }
    var address = in_addr()
    withUnsafeMutableBytes(of: &address) { raw in
        consumed.copyBytes(to: raw, from: 4..<8)
    }
    var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
    var rawAddress = address
    var peer: String?
    if inet_ntop(AF_INET, &rawAddress, &buffer, socklen_t(buffer.count)) != nil {
        peer = String(cString: buffer)
    }
    let token = length == 40 ? Data(consumed.suffix(32)) : nil
    return BridgePreamble(peer: peer, token: token)
}

private func readExact(_ fd: Int32, _ count: Int) -> Data? {
    guard count > 0 else { return Data() }
    var buffer = [UInt8](repeating: 0, count: count)
    var offset = 0
    while offset < count {
        let received = buffer.withUnsafeMutableBytes { raw -> Int in
            guard let base = raw.baseAddress else { return 0 }
            return Darwin.read(fd, base.advanced(by: offset), count - offset)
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

enum ViewerDecision {
    case control
    case watchOnly
    case refuse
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

/// Shows a dialog on this Mac and blocks until it is answered. No answer in
/// 25 seconds counts as a refusal. Uses `osascript` so the command-line host
/// needs no AppKit run loop.
private func askHostUser(peer: String) -> ViewerDecision {
    // Only characters an IP address can contain reach the AppleScript source.
    let safePeer = String(peer.filter { $0.isHexDigit || $0 == "." || $0 == ":" })
    let label = safePeer.isEmpty ? "A device" : safePeer
    let script = "display dialog \"\(label) wants to view this screen.\" "
        + "with title \"OrchardPane connection request\" "
        + "buttons {\"Refuse\", \"Watch only\", \"Allow control\"} "
        + "default button \"Refuse\" cancel button \"Refuse\" giving up after 25"
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    process.arguments = ["-e", script]
    let output = Pipe()
    process.standardOutput = output
    process.standardError = FileHandle.nullDevice
    do {
        try process.run()
    } catch {
        log("consent prompt unavailable (\(error)); refusing viewer")
        return .refuse
    }
    let data = output.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    let answer = String(data: data, encoding: .utf8) ?? ""
    if answer.contains("gave up:true") { return .refuse }
    if answer.contains("button returned:Allow control") { return .control }
    if answer.contains("button returned:Watch only") { return .watchOnly }
    return .refuse
}

final class StreamServer {
    private let options: HostOptions
    private let viewerLock = NSLock()
    private var activeViewers = 0
    private var pairedListener: PairedListener?

    init(options: HostOptions) {
        self.options = options
    }

    func run() throws {
        let isPaired = options.pairingKeyFile != nil || options.pairingPin != nil
        let listener = try makeListener(port: !isPaired ? options.port : 0,
                                        loopback: isPaired)
        if isPaired {
            var address = sockaddr_in()
            var length = socklen_t(MemoryLayout<sockaddr_in>.size)
            let result = withUnsafeMutablePointer(to: &address) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(listener, $0, &length) }
            }
            guard result == 0 else { throw HostError.network("cannot locate private listener") }
            // Each connection authenticates on its own and the bridge hands the
            // accepted token to the backend session; there is no host-wide media
            // token any more (OPA2 derives one per pairing).
            let secure = try PairedListener(port: options.port,
                                            backendPort: UInt16(bigEndian: address.sin_port),
                                            keyFile: options.pairingKeyFile,
                                            pin: options.pairingPin,
                                            allowLegacyPairing: options.allowLegacyPairing)
            pairedListener = secure
            secure.start()
            if options.pairingPin != nil {
                log("TLS 1.3 pairing enabled; PIN pairing active (OPA2, OPA1 allowed: \(options.allowLegacyPairing))")
            } else if let keyFile = options.pairingKeyFile {
                log("TLS 1.3 pairing enabled; pairing key stored in \(keyFile) (OPA2, OPA1 allowed: \(options.allowLegacyPairing))")
            }
        }
        log("OrchardPane host listening on 0.0.0.0:\(options.port)")
        log("waiting for a client...")

        while true {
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

            let session = ClientSession(fd: clientFD, options: options)
            DispatchQueue.global(qos: .userInitiated).async {
                session.run()
                self.viewerLock.lock()
                self.activeViewers -= 1
                self.viewerLock.unlock()
            }
        }
    }
}

final class ClientSession {
    private let fd: Int32
    private let options: HostOptions
    /// OPV2 sealing key for this session. A paired connection gets it from the
    /// bridge preamble (the PAKE-derived or stored pairing token); a direct
    /// connection has none and sends plaintext UDP.
    private var mediaToken: Data?
    private let writeLock = NSLock()
    private let stats = StreamStats()

    private var seq: UInt32 = 0
    private var closed = false
    private var ready = false
    private var capturer: ScreenCapturer?
    private var encoder: VideoEncoder?
    private var framePacer: FramePacer?
    private var injector: InputInjector?
    private var udpSender: UnsafeMutableRawPointer?
    private let timingLock = NSLock()
    private var lastTimingSentUs: UInt64 = 0
    private let timingQueue = DispatchQueue(label: "orchardpane.opv2.timing", qos: .utility)
    private var lastHello: HelloRequest?
    private var peerOverride: String?
    /// Set from `--view-only` or the consent prompt; input and clipboard are ignored.
    private var viewOnly: Bool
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
    private let replayQueue = DispatchQueue(label: "orchardpane.mock.replay", qos: .userInitiated)
    /// Current ABR rung and encoder bitrate; kept so a resolution restart uses
    /// the latest decision instead of the hello defaults.
    private var activeResolutionPercent = 100
    private var activeBitrateKbps = 0
    /// Pointer coordinates remain in the geometry advertised by the last ACK;
    /// an ABR resolution restart must not change the input mapping.
    private var inputFrameSize = CGSize.zero
    private var restartingMedia = false
    private var lastUplinkLog = Date.distantPast
    /// Per-frame host stage histograms and the last completed one-second window.
    private let latencyWindow = LatencyWindow()
    private let latencySampler: LatencySampler
    private let latencyLock = NSLock()
    private var latencySnapshot = LatencySnapshot(windowMilliseconds: 1_000, stages: [])
    private var lastLatencyRotateUs: UInt64 = 0

    /// An authenticated OPV2 sender reads sealed client NACKs from its UDP
    /// socket, so the client can skip the TCP control stream for repairs.
    private var udpUplinkFlags: UInt8 {
        udpSender != nil && mediaToken?.count == 32 ? 0x01 : 0
    }

    private func logUplinkStats(_ sender: UnsafeMutableRawPointer, final: Bool) {
        guard mediaToken?.count == 32 else { return }
        var accepted: UInt64 = 0
        var rejected: UInt64 = 0
        opv2_sender_uplink_stats(sender, &accepted, &rejected)
        log("OPV2 UDP uplink\(final ? " (session end)" : ""): \(accepted) NACKs accepted, \(rejected) datagrams rejected")
    }

    init(fd: Int32, options: HostOptions) {
        self.fd = fd
        self.options = options
        self.viewOnly = options.viewOnly
        self.mediaToken = nil
        self.latencySampler = LatencySampler(interval: options.latencySample)
    }

    func run() {
        configureSocket()
        let preamble = readBridgePreamble(fd)
        peerOverride = preamble.peer
        mediaToken = preamble.token
        defer { cleanup() }

        guard let headerData = readExact(fd, OPV1Header.size),
              let header = try? OPV1Header.decode(headerData),
              header.type == .hello else {
            log("client: expected a hello packet")
            return
        }
        guard Int(header.payloadLength) <= maximumHelloPayload,
              let helloData = readExact(fd, Int(header.payloadLength)),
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

        if options.requireConsent {
            let peer = peerOverride ?? peerAddress(fd)
            switch askHostUser(peer: peer) {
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
        if viewOnly {
            log("viewer is watch-only; input and clipboard are ignored")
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
        let display = try selectedDisplay()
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

        let capturer = ScreenCapturer()
        capturer.configure(display: display)
        self.capturer = capturer

        let injector = InputInjector(
            pointSize: pointBounds.size,
            frameSize: inputFrameSize == .zero ? negotiatedInputSize : inputFrameSize,
            origin: pointBounds.origin
        )
        self.injector = injector

        // A resolution restart keeps the existing connected UDP socket: the
        // client keeps sending to the port advertised in the original ACK.
        let udpSourcePort: UInt16? = if restart {
            udpSender.map { opv2_sender_local_port($0) }
        } else {
            startUDPSender(hello: hello, bitrate: bitrate)
        }
        let udpActive = udpSourcePort != nil
        activeResolutionPercent = scale
        activeBitrateKbps = bitrate

        if options.steadyCadence && fps <= 60 {
            let pacer = FramePacer(fps: fps) { [weak encoder] pixelBuffer, ptsMicros, captureUs in
                encoder?.encode(pixelBuffer: pixelBuffer,
                                ptsMicros: ptsMicros,
                                captureHostUs: hostMonotonicMicros(),
                                captureUs: captureUs)
            }
            framePacer = pacer
            pacer.start()
        } else {
            framePacer = nil
        }
        capturer.onFrame = { [weak self, weak encoder] pixelBuffer, time in
            let captureStartUs = hostMonotonicMicros()
            guard let self else { return }
            if let pacer = self.framePacer {
                pacer.submit(
                    pixelBuffer, captureUs: Self.elapsedMicroseconds(since: captureStartUs))
                return
            }
            guard let encoder else { return }
            let seconds = CMTimeGetSeconds(time)
            let micros: UInt64 = seconds.isFinite && seconds >= 0
                ? UInt64(seconds * 1_000_000)
                : hostMonotonicMicros()
            encoder.encode(pixelBuffer: pixelBuffer,
                           ptsMicros: micros,
                           captureHostUs: hostMonotonicMicros(),
                           captureUs: Self.elapsedMicroseconds(since: captureStartUs))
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
            if self.sendEncoded(frame) {
                self.stats.record(bytes: frame.count, keyframe: frame.keyframe)
            }
        }

        capturer.onError = { [weak self] message in
            log("capture error: \(message)")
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
            uplinkFlags: udpUplinkFlags
        )

        do {
            try startCaptureSync(capturer, width: width, height: height, fps: fps, showCursor: options.showCursor)
        } catch {
            // The handshake has not been answered yet; `run` reports the
            // failure to the client before closing the socket.
            throw error
        }

        guard !restart else {
            // ready stays true across a resolution restart; only the encoder
            // and capture geometry change.
            return
        }

        // Write the ack and open the video gate under the same lock, otherwise
        // the first encoded frame could overtake the handshake on the wire.
        writeLock.lock()
        if !closed {
            seq &+= 1
            if writeAll(fd, encodePacket(type: .helloAck, flags: 0, seq: seq, payload: ack)) {
                ready = true
            } else {
                closed = true
            }
        }
        writeLock.unlock()

        log("streaming \(width)x\(height) \(codec.label) @ \(fps) fps, \(bitrate) kbps, display \(display.displayID), \(options.rateControl.rawValue), \(udpActive ? "UDP/OPV2" : "TCP/OPV1")")
    }

    private func readLoop() {
        while true {
            guard let headerData = readExact(fd, OPV1Header.size) else {
                return
            }
            let header: OPV1Header
            do {
                // The shared decoder accepts unknown types and enforces the
                // 16 MiB limit before this host reads the body (D-03, D-04).
                header = try OPV1Header.decode(headerData)
            } catch {
                log("client: invalid OPV1 header: \(error)")
                return
            }
            guard let payload = readExact(fd, Int(header.payloadLength)) else {
                return
            }

            switch header.type {
            case .mouse:
                if !viewOnly, let event = MouseEvent.parse(payload) {
                    injector?.postMouse(event)
                    if options.mockStream != nil {
                        log("MOCK MOUSE x=\(event.x) y=\(event.y) buttons=\(event.buttons) action=\(event.actionRaw) scroll=\(event.scrollX),\(event.scrollY)")
                    }
                }
            case .key:
                if !viewOnly, let event = KeyEvent.parse(payload) {
                    injector?.postKey(event)
                    if options.mockStream != nil { log("MOCK KEY down=\(event.down) keysym=\(event.keysym)") }
                }
            case .control:
                if let event = ControlEvent.parse(payload) {
                    handleControl(event)
                }
            case .ping:
                // An empty or short ping is valid; the missing timestamp is 0.
                let clientSend = PingEvent.parse(payload).clientSendMicroseconds
                let received = hostMonotonicMicros()
                sendPacket(type: .pong, flags: 0, payload: PongPayload(
                    clientSendMicroseconds: clientSend,
                    hostReceiveMicroseconds: received,
                    hostSendMicroseconds: hostMonotonicMicros()
                ).encoded)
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
                        log("OPV2 ABR: \(kbps) kbps, parity \(decision.fec_parity_shards), resolution \(decision.resolution_percent)%")
                        if decision.reason == 1 {
                            encoder?.requestKeyframe()
                        }
                        let targetResolution = Int(decision.resolution_percent)
                        if (50...100).contains(targetResolution),
                           targetResolution != activeResolutionPercent {
                            do {
                                try reconfigureResolution(percent: targetResolution)
                            } catch {
                                sendPacket(type: .notice, flags: 0,
                                           payload: OPV1Notice.payload("Resolution change failed: \(error)"))
                            }
                        }
                    }
                }
            case .clipboard:
                guard !viewOnly, let text = OPV1Clipboard.text(from: payload) else { continue }
                if options.mockStream == nil { HostClipboard.write(text) }
                else { log("MOCK clipboard received bytes=\(payload.count)") }
            case .gamepad:
                // Type 16 is a valid extension. This host has no gamepad
                // support, so it ignores the packet like any unknown type (D-11).
                break
            default:
                // Unknown types are framed and ignored; never close for them.
                break
            }
        }
    }

    private func handleControl(_ event: ControlEvent) {
        // Unknown commands are ignored; the connection stays open (D-09).
        guard let command = event.command else { return }
        switch command {
        case .requestKeyframe:
            encoder?.requestKeyframe()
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
                catch { sendPacket(type: .notice, flags: 0, payload: OPV1Notice.payload("Frame rate update failed: \(error)")) }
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
                let route = encoding == .opus ? (udp ? " over OPV2 UDP" : " over TCP") : ""
                log("client audio: \(encoding.map { $0.capabilityName } ?? "off")\(route)")
            }
        case .clipboardRead:
            guard !viewOnly else { return }
            let text = options.mockStream == nil ? HostClipboard.read() : "OrchardPane mock clipboard"
            sendPacket(type: .clipboard, flags: 0, payload: OPV1Clipboard.payload(text))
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
                sendPacket(type: .notice, flags: 0, payload: OPV1Notice.payload("Display switch failed: \(error)"))
            }
        }
    }

    private func selectedDisplay() throws -> SCDisplay {
        if selectedDisplayID == 0 { return try syncMainDisplay() }
        let id = selectedDisplayID
        // The session's socket thread is a dedicated blocking thread, so the
        // async lookup is bridged here rather than made async all the way up.
        return try SyncBridge.await(timeout: 10) {
            guard let display = try await ScreenCapturer.availableDisplays().first(where: { $0.displayID == id }) else {
                throw HostError.capture("selected display is unavailable")
            }
            return DisplayResult(display)
        }.display
    }

    private func availableDisplayList() throws -> [RemoteDisplay] {
        if options.mockStream != nil {
            return [RemoteDisplay(id: 1, name: "Mock primary", width: 1280, height: 720),
                    RemoteDisplay(id: 2, name: "Mock secondary", width: 1280, height: 720)]
        }
        return try SyncBridge.await(timeout: 10) {
            try await ScreenCapturer.availableDisplays().map {
                RemoteDisplay(id: $0.displayID, name: "Display \($0.displayID)",
                              width: Int(CGDisplayPixelsWide($0.displayID)),
                              height: Int(CGDisplayPixelsHigh($0.displayID)))
            }
        }
    }

    private func sendCapabilities() {
        do {
            let features = HostFeatures(audio: true, clipboard: true, displays: try availableDisplayList(),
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
            uplinkFlags: udpUplinkFlags)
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
              let session = hello.udpSession, port != 0,
              let peer = peerOverride ?? peerIPv4(fd) else { return nil }
        if let mediaToken, mediaToken.count == 32 {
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
            log("OPV2 UDP sender could not start; using TCP")
            return nil
        }
        let localPort = opv2_sender_local_port(sender)
        log("OPV2 UDP sender ready for \(peer):\(port) local:\(localPort)\(mediaToken == nil ? "" : " (AES-GCM)")")
        return localPort
    }

    /// Opus is offered when this Mac can encode it and the operator allows it.
    private var opusOffered: Bool { !options.disableOpus && OpusEncoder.isAvailable }

    /// Sends one captured audio buffer in the negotiated encoding.
    ///
    /// `rebase` maps a host-clock PTS onto the video timeline (nil until the
    /// first video frame sets the base). Opus leaves on the OPV2 sender when
    /// UDP is active, sealed with the session's AES-GCM key when paired, and
    /// otherwise as OPV1 type 13 on the reliable connection. Runs on the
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
            // A sender must never put an empty PCM body on the wire (D-14).
            if let pts = rebase(samples.ptsMicros),
               let payload = AudioCapture.pcmPayload(samples, ptsMicros: pts) {
                sendPacket(type: .audio, flags: 0, payload: payload)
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
                    if result != 0 { log("OPV2 audio send failed (code \(result))") }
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
        } catch {
            log("resolution restart failed: \(error); restoring \(previous)%")
            try? startStream(hello: hello, resolutionPercent: previous,
                             bitrateOverride: activeBitrateKbps, restart: true)
            encoder?.requestKeyframe()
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
        let sendHostUs = hostMonotonicMicros()
        let sendStartUs = hostMonotonicMicros()
        let pts = UInt32(truncatingIfNeeded: frame.ptsMicros)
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
        let sendUs = Self.elapsedMicroseconds(since: sendStartUs)
        recordLatency(frame: frame, sendUs: sendUs, sendHostUs: sendHostUs)
        maybeSendTiming(frame: frame, sendHostUs: sendHostUs, sendUs: sendUs)
        if result == 1 {
            // The bounded transport queue is full. Dropping the newest frame
            // keeps latency bounded; the next keyframe resynchronizes the
            // decoder instead of letting an ever-growing queue add delay.
            return false
        }
        if result != 0 {
            log("OPV2 UDP send failed (code \(result))")
            return false
        }
        return true
    }

    private func maybeSendTiming(frame: VideoFrame, sendHostUs: UInt64, sendUs: UInt32) {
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

        let captureToSendUs = sendHostUs >= frame.captureHostUs
            ? sendHostUs - frame.captureHostUs
            : 0
        let stages: TimingStages?
        if let captureUs = frame.captureUs, let encodeUs = frame.encodeUs {
            stages = TimingStages(
                captureMicroseconds: captureUs,
                encodeMicroseconds: encodeUs,
                sendMicroseconds: sendUs)
        } else {
            // A mock/replay frame has no measured stages; send the legacy form
            // rather than reporting fabricated zeros.
            stages = nil
        }
        var window: TimingWindow?
        if stages != nil {
            latencyLock.lock()
            let snapshot = latencySnapshot
            latencyLock.unlock()
            window = TimingWindow(snapshot: snapshot)
        }
        let payload = TimingPayload(
            framePTSMicroseconds: UInt32(truncatingIfNeeded: frame.ptsMicros),
            captureHostMicroseconds: frame.captureHostUs,
            sendHostMicroseconds: sendHostUs,
            captureToSendMicroseconds: UInt32(clamping: captureToSendUs),
            stages: stages,
            window: window
        ).encoded
        timingQueue.async { [weak self] in
            self?.sendPacket(type: .timing, flags: 0, payload: payload)
        }
    }

    /// Records one measured frame in the one-second host window.
    private func recordLatency(frame: VideoFrame, sendUs: UInt32, sendHostUs: UInt64) {
        guard let captureUs = frame.captureUs, let encodeUs = frame.encodeUs else { return }
        latencyWindow.record(.capture, microseconds: captureUs)
        latencyWindow.record(.encode, microseconds: encodeUs)
        latencyWindow.record(.send, microseconds: sendUs)
        if latencySampler.shouldSample() {
            log("latency frame pts=\(frame.ptsMicros) capture_us=\(captureUs) "
                + "encode_us=\(encodeUs) send_us=\(sendUs)")
        }
        rotateLatencyWindow(sendHostUs: sendHostUs)
    }

    /// Rotates the one-second window and logs its host stages.
    private func rotateLatencyWindow(sendHostUs: UInt64) {
        var snapshot: LatencySnapshot?
        latencyLock.lock()
        let last = lastLatencyRotateUs
        if last == 0 || sendHostUs &- last >= 1_000_000 {
            lastLatencyRotateUs = sendHostUs
            let taken = latencyWindow.takeSnapshot(windowMilliseconds: 1_000)
            latencySnapshot = taken
            snapshot = taken
        }
        latencyLock.unlock()
        guard let snapshot else { return }
        let capture = snapshot.percentiles(for: .capture)
        let encode = snapshot.percentiles(for: .encode)
        let send = snapshot.percentiles(for: .send)
        log("latency host capture_us=\(capture.p50Microseconds)/\(capture.p95Microseconds)/"
            + "\(capture.p99Microseconds) encode_us=\(encode.p50Microseconds)/"
            + "\(encode.p95Microseconds)/\(encode.p99Microseconds) send_us="
            + "\(send.p50Microseconds)/\(send.p95Microseconds)/\(send.p99Microseconds) "
            + "samples=\(capture.samples)")
    }

    private static func elapsedMicroseconds(since startUs: UInt64) -> UInt32 {
        let now = hostMonotonicMicros()
        return UInt32(clamping: now >= startUs ? now - startUs : 0)
    }

    @discardableResult
    private func sendVideo(_ frame: VideoFrame) -> Bool {
        writeLock.lock()
        guard ready, !closed else {
            writeLock.unlock()
            return false
        }
        seq &+= 1
        let sendHostUs = hostMonotonicMicros()
        let sendStartUs = hostMonotonicMicros()
        let packet: Data
        do {
            packet = try frame.encode(type: .video, seq: seq)
        } catch {
            writeLock.unlock()
            log("client: cannot encode video frame: \(error)")
            return false
        }
        // TCP send_us is packetisation only: the blocking socket write is
        // network transit and does not belong in the host CPU stage.
        let sendUs = Self.elapsedMicroseconds(since: sendStartUs)
        let written = writeAll(fd, packet)
        if !written {
            closed = true
        }
        writeLock.unlock()
        if written {
            recordLatency(frame: frame, sendUs: sendUs, sendHostUs: sendHostUs)
            maybeSendTiming(frame: frame, sendHostUs: sendHostUs, sendUs: sendUs)
        }
        return written
    }

    private func sendPacket(type: PacketType, flags: UInt8, payload: Data) {
        writeLock.lock()
        defer { writeLock.unlock() }
        guard !closed else { return }
        seq &+= 1
        let packet = encodePacket(type: type, flags: flags, seq: seq, payload: payload)
        if !writeAll(fd, packet) {
            closed = true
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
        stopMedia()
        capturer?.onFrame = nil
        capturer?.onError = nil
        encoder?.onFrame = nil
        injector?.releaseAll()

        if let sender = udpSender {
            logUplinkStats(sender, final: true)
            opv2_sender_free(sender)
            udpSender = nil
        }

        if let capturer {
            stopCaptureSync(capturer)
        }
        encoder?.invalidate()

        writeLock.lock()
        closed = true
        writeLock.unlock()

        close(fd)
        log("client disconnected")
    }
}
