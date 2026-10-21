import Foundation
import Dispatch
import Darwin
import CoreGraphics
import CoreMedia
import CoreVideo
import COPV2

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

private func makeListener(port: UInt16) throws -> Int32 {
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
    address.sin_addr = in_addr(s_addr: INADDR_ANY)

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

final class StreamServer {
    private let options: HostOptions
    private let busyLock = NSLock()
    private var busy = false

    init(options: HostOptions) {
        self.options = options
    }

    func run() throws {
        let listener = try makeListener(port: options.port)
        log("OrchardPane host listening on 0.0.0.0:\(options.port)")
        log("waiting for a client...")

        while true {
            let clientFD = acceptClient(listener)
            if clientFD < 0 {
                continue
            }

            busyLock.lock()
            let alreadyBusy = busy
            if !alreadyBusy { busy = true }
            busyLock.unlock()

            if alreadyBusy {
                let ack = encodeHelloAck(status: .busy, codec: 1, width: 0, height: 0,
                                         fps: 0, displayID: 0, pointWidth: 0, pointHeight: 0)
                _ = writeAll(clientFD, encodePacket(type: .helloAck, flags: 0, seq: 0, payload: ack))
                close(clientFD)
                log("rejected client: a stream is already active")
                continue
            }

            let session = ClientSession(fd: clientFD, options: options)
            DispatchQueue.global(qos: .userInitiated).async {
                session.run()
                self.busyLock.lock()
                self.busy = false
                self.busyLock.unlock()
            }
        }
    }
}

final class ClientSession {
    private let fd: Int32
    private let options: HostOptions
    private let writeLock = NSLock()
    private let stats = StreamStats()

    private var seq: UInt32 = 0
    private var closed = false
    private var ready = false
    private var capturer: ScreenCapturer?
    private var encoder: VideoEncoder?
    private var injector: InputInjector?
    private var udpSender: UnsafeMutableRawPointer?
    private let timingLock = NSLock()
    private var lastTimingSentUs: UInt64 = 0
    private let timingQueue = DispatchQueue(label: "orchardpane.opv2.timing", qos: .utility)

    init(fd: Int32, options: HostOptions) {
        self.fd = fd
        self.options = options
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

    private func startStream(hello: HelloRequest) throws {
        let display = try syncMainDisplay()
        let pointBounds = CGDisplayBounds(display.displayID)
        let pixelWidth = max(2, Int(CGDisplayPixelsWide(display.displayID)))
        let pixelHeight = max(2, Int(CGDisplayPixelsHigh(display.displayID)))
        let requestedFps = min(max(1, Int(hello.fps)), max(1, options.fps))
        var fps = requestedFps

        // A 120 fps capture is only meaningful when the Mac is actually
        // scanning out at 120 Hz. The client opts in with hello flag bit 0;
        // the host operator can still disable the switch with --no-match-refresh.
        if options.matchRefresh && hello.matchDisplayRefresh {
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

        // The viewer negotiates its own rate, but the operator's --bitrate is a
        // hard ceiling so a remote user cannot saturate a constrained link.
        let bitrate = min(min(max(1000, Int(hello.bitrateKbps)), max(1000, options.bitrateKbps)), 100_000)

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
            frameSize: CGSize(width: width, height: height)
        )
        self.injector = injector

        var udpActive = false
        if hello.useUdp,
           let udpPort = hello.udpPort,
           let udpSession = hello.udpSession,
           udpPort != 0,
           let peer = peerIPv4(fd) {
            let bitrateBps = UInt32(bitrate) * 1000
            let handle = peer.withCString { peerCString in
                opv2_sender_new(udpSession, peerCString, udpPort, bitrateBps, 10, 2, 8)
            }
            if let handle {
                self.udpSender = handle
                udpActive = true
                log("OPV2 UDP sender ready for \(peer):\(udpPort), session \(udpSession)")
            } else {
                log("OPV2 UDP sender could not start; falling back to TCP video")
            }
        }

        capturer.onFrame = { pixelBuffer, time in
            let seconds = CMTimeGetSeconds(time)
            let micros: UInt64 = seconds.isFinite && seconds >= 0
                ? UInt64(seconds * 1_000_000)
                : hostMonotonicMicros()
            encoder.encode(pixelBuffer: pixelBuffer,
                           ptsMicros: micros,
                           captureHostUs: hostMonotonicMicros())
        }

        encoder.onFrame = { [weak self] frame in
            guard let self = self else { return }
            if self.sendEncoded(frame) {
                self.stats.record(bytes: frame.data.count, keyframe: frame.keyframe)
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
            transport: udpActive ? 1 : 0
        )

        do {
            try startCaptureSync(capturer, width: width, height: height, fps: fps, showCursor: options.showCursor)
        } catch {
            // The handshake has not been answered yet; `run` reports the
            // failure to the client before closing the socket.
            throw error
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
                if let event = MouseEvent.parse(payload), let injector {
                    injector.postMouse(event)
                }
            case .key:
                if let event = KeyEvent.parse(payload), let injector {
                    injector.postKey(event)
                }
            case .control:
                if let event = ControlEvent.parse(payload) {
                    handleControl(event)
                }
            case .ping:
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
                    var decision = Opv2Decision(target_bitrate_bps: 0,
                                                fec_parity_shards: 0,
                                                changed: 0,
                                                reason: 0,
                                                reserved: 0)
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
                        encoder?.setBitrate(kbps: kbps)
                        log("OPV2 ABR: \(kbps) kbps, parity \(decision.fec_parity_shards)")
                    }
                }
            default:
                break
            }
        }
    }

    private func handleControl(_ event: ControlEvent) {
        switch event.command {
        case .requestKeyframe:
            encoder?.requestKeyframe()
        case .setBitrate:
            let requested = max(1000, Int(event.value))
            let cap = max(1000, options.bitrateKbps)
            let kbps = min(requested, cap)
            if kbps != requested {
                log("client requested \(requested) kbps; host ceiling is \(cap) kbps")
            }
            encoder?.setBitrate(kbps: kbps)
            if let sender = udpSender {
                _ = opv2_sender_set_bitrate(sender, UInt32(kbps) * 1000)
            }
        case .setFps:
            log("client requested \(event.value) fps (applies on next connection)")
        }
    }

    @discardableResult
    private func sendEncoded(_ frame: VideoFrame) -> Bool {
        guard let sender = udpSender else {
            return sendVideo(frame)
        }
        let pts = UInt32(truncatingIfNeeded: frame.ptsMicros)
        let sendHostUs = hostMonotonicMicros()
        let result = frame.data.withUnsafeBytes { raw -> Int32 in
            guard let base = raw.bindMemory(to: UInt8.self).baseAddress else {
                return -1
            }
            return opv2_sender_send_frame(sender,
                                          base,
                                          frame.data.count,
                                          pts,
                                          frame.keyframe ? 1 : 0)
        }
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
        maybeSendTiming(frame: frame, sendHostUs: sendHostUs)
        return true
    }

    private func maybeSendTiming(frame: VideoFrame, sendHostUs: UInt64) {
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
            closed = true
            return false
        }
        return true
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
        capturer?.onFrame = nil
        capturer?.onError = nil
        encoder?.onFrame = nil
        injector?.releaseAll()

        if let sender = udpSender {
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
