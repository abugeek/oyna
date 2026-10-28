import AVFoundation
import AppKit
import CoreMedia
import Network
import OrchardStreamCore
import VideoToolbox

private let logQueue = DispatchQueue(label: "orchard.native.log")
private let logPath = "/tmp/orchard-native.log"
func log(_ text: String) {
    let line = Data(("[native] " + text + "\n").utf8)
    logQueue.async {
        FileHandle.standardError.write(line)
        let manager = FileManager.default
        if !manager.fileExists(atPath: logPath) {
            manager.createFile(atPath: logPath, contents: nil)
        }
        if let handle = FileHandle(forWritingAtPath: logPath) {
            defer { try? handle.close() }
            try? handle.seekToEnd()
            try? handle.write(contentsOf: line)
        }
    }
}

private func monotonicMicroseconds() -> UInt64 {
    DispatchTime.now().uptimeNanoseconds / 1_000
}

/// Viewer-side latency state: local histograms, the host window from timing
/// packets, and the lowest-RTT ping/pong offset. Text is the native client's
/// stats output, so this renders the table as a log line once per second.
private final class ClientLatency: @unchecked Sendable {
    private let lock = NSLock()
    private let window = LatencyWindow()
    private let clockOffset = LatencyClockOffsetEstimator()
    private var hostWindow: TimingWindow?
    private var lastTransitUs: UInt32?
    private var lastCaptureAgeUs: UInt32?

    func recordReceive(_ microseconds: UInt32?) {
        guard let microseconds else { return }
        window.record(.recv, microseconds: microseconds)
    }

    func recordDecode(_ microseconds: UInt32) {
        window.record(.decode, microseconds: microseconds)
    }

    func recordPresent(_ microseconds: UInt32) {
        window.record(.present, microseconds: microseconds)
    }

    func recordPong(_ pong: PongEvent, receivedAtUs: UInt64) {
        clockOffset.record(
            clientSendMicroseconds: pong.clientSendMicroseconds,
            hostReceiveMicroseconds: pong.hostReceiveMicroseconds,
            hostSendMicroseconds: pong.hostSendMicroseconds,
            clientReceiveMicroseconds: receivedAtUs)
    }

    func recordTiming(_ timing: TimingPayload, receivedAtUs: UInt64) {
        lock.lock()
        if let window = timing.window {
            hostWindow = window
        }
        let offset = clockOffset.snapshot
        if offset.hasSample {
            lastTransitUs = offset.transitMicroseconds(
                sendHost: timing.sendHostMicroseconds, clientReceipt: receivedAtUs)
            lastCaptureAgeUs = offset.captureAgeMicroseconds(
                captureHost: timing.captureHostMicroseconds, clientReceipt: receivedAtUs)
        }
        lock.unlock()
    }

    /// Rotates the viewer window and formats the current per-stage table.
    func summary() -> String {
        let viewer = window.takeSnapshot(windowMilliseconds: 1_000)
        lock.lock()
        let host = hostWindow
        let offset = clockOffset.snapshot
        let transit = lastTransitUs
        let captureAge = lastCaptureAgeUs
        lock.unlock()

        var parts = [
            "latency viewer recv_us=\(triple(viewer.percentiles(for: .recv)))",
            "decode_us=\(triple(viewer.percentiles(for: .decode)))",
            "present_us=\(triple(viewer.percentiles(for: .present)))",
            "reassemble_us=n/a(TCP)",
        ]
        if let host {
            parts.append(
                "host est. capture_us=\(hostTriple(host.capture)) "
                    + "encode_us=\(hostTriple(host.encode)) "
                    + "send_us=\(hostTriple(host.send)) samples=\(host.samples)")
        } else {
            parts.append("host est. capture_us=n/a encode_us=n/a send_us=n/a")
        }
        if offset.hasSample {
            parts.append("offset_us=\(offset.offsetMicroseconds) rtt_us=\(offset.rttMicroseconds)")
        } else {
            parts.append("offset_us=n/a")
        }
        if let transit {
            parts.append("transit_us=\(transit)")
        }
        if let captureAge {
            parts.append("capture_age_us=\(captureAge)")
        }
        return parts.joined(separator: " | ")
    }

    private func triple(_ values: LatencyPercentiles) -> String {
        guard values.measured else { return "n/a" }
        return "\(values.p50Microseconds)/\(values.p95Microseconds)/\(values.p99Microseconds)"
            + "(n=\(values.samples))"
    }

    private func hostTriple(_ values: TimingPercentiles) -> String {
        "\(values.p50Microseconds)/\(values.p95Microseconds)/\(values.p99Microseconds)"
    }
}

private struct NalUnit {
    let type: UInt8
    let data: Data
}

private func splitAnnexB(_ data: Data) -> [NalUnit] {
    AnnexB.split(data).compactMap { data in
        guard let first = data.first else { return nil }
        return NalUnit(type: VideoCodec.hevc.nalType(first), data: data)
    }
}

private final class HostConnection {
    private let host: String
    private let port: UInt16
    private let queue = DispatchQueue(label: "orchard.native.network")
    private let width: UInt16
    private let height: UInt16
    private let fps: UInt16
    private let bitrate: UInt32
    private let renderer: NativeRenderer
    private let latency: ClientLatency
    private var connection: NWConnection?
    private var retryTimer: DispatchSourceTimer?
    private var pingTimer: DispatchSourceTimer?
    private var policy = ReconnectPolicy()
    private var stopped = false
    private var sentHello = false
    private var framer = OPV1Framer()
    var onVideoSize: ((Int, Int) -> Void)?

    init(
        host: String,
        port: UInt16,
        width: UInt16,
        height: UInt16,
        fps: UInt16,
        bitrate: UInt32,
        renderer: NativeRenderer,
        latency: ClientLatency
    ) {
        self.host = host
        self.port = port
        self.width = width
        self.height = height
        self.fps = fps
        self.bitrate = bitrate
        self.renderer = renderer
        self.latency = latency
        renderer.onKeyframeRequest = { [weak self] in
            self?.requestKeyframe()
        }
    }

    deinit {
        retryTimer?.cancel()
        pingTimer?.cancel()
    }

    func start() {
        queue.async { [weak self] in
            self?.connectNextAttempt()
        }
    }

    /// Stops the retry loop, pings and the current socket. Idempotent. Uses a
    /// synchronous hop so application termination cannot exit before the
    /// timers and socket are cancelled.
    func shutdown() {
        queue.sync {
            guard !stopped else { return }
            stopped = true
            policy.shutdown()
            stopPings()
            renderer.setConnectionReady(false)
            retryTimer?.cancel()
            retryTimer = nil
            if let connection {
                self.connection = nil
                connection.stateUpdateHandler = nil
                connection.cancel()
            }
            log("client shutdown")
        }
    }

    private func connectNextAttempt() {
        guard !stopped else { return }
        guard let attempt = policy.beginAttempt() else { return }
        sentHello = false
        framer.reset()
        let endpoint = NWEndpoint.Host(host)
        // Port 0 means "let the system choose"; NWEndpoint.Port(rawValue:) has
        // no value for it, and `.any` is exactly that request.
        let endpointPort = NWEndpoint.Port(rawValue: port) ?? .any
        let connection = NWConnection(host: endpoint, port: endpointPort, using: .tcp)
        self.connection = connection
        log("connecting to \(host):\(port) (attempt \(attempt))")
        connection.stateUpdateHandler = { [weak self, weak connection] state in
            guard let self, let connection, self.connection === connection else { return }
            self.handle(state, connection: connection)
        }
        connection.start(queue: queue)
    }

    private func handle(_ state: NWConnection.State, connection: NWConnection) {
        switch state {
        case .ready:
            policy.connectionReady(at: monotonicMicroseconds())
            log("connected to \(host):\(port) (attempt \(policy.attempt))")
            renderer.setConnectionReady(true)
            sendHello()
            startPings()
            receive(from: connection)
        case .waiting(let error):
            fail(connection, error: error, message: "connection waiting: \(error)")
        case .failed(let error):
            fail(connection, error: error, message: "connection failed: \(error)")
        case .cancelled:
            // We cancel only from fail()/shutdown after clearing the handler,
            // so a cancelled callback here is unexpected.
            if self.connection === connection {
                self.connection = nil
                log("connection cancelled")
            }
        default:
            break
        }
    }

    /// Stops the current socket, logs one failure line and schedules a retry.
    private func fail(_ connection: NWConnection, error: Error?, message: String) {
        guard self.connection === connection else { return }
        self.connection = nil
        stopPings()
        renderer.setConnectionReady(false)
        connection.stateUpdateHandler = nil
        connection.cancel()
        let decision = policy.connectionFailed(
            at: monotonicMicroseconds(), reason: Self.failureReason(error))
        if decision.showLocalNetworkHint {
            log(
                "macOS Local Network permission may be missing "
                    + "(System Settings > Privacy & Security > Local Network)")
        }
        guard let nextAttempt = decision.nextAttempt else {
            log("connection stopped")
            return
        }
        let delayMilliseconds = decision.delayMicroseconds / 1_000
        log(
            "\(message) (attempt \(decision.attempt)); retrying in "
                + "\(delayMilliseconds) ms as attempt \(nextAttempt)")
        scheduleRetry(afterMicroseconds: decision.delayMicroseconds)
    }

    private func scheduleRetry(afterMicroseconds delay: UInt64) {
        retryTimer?.cancel()
        let timer = DispatchSource.makeTimerSource(queue: queue)
        let microseconds = Int(min(max(delay, 1), 60_000_000))
        timer.schedule(
            deadline: .now() + .microseconds(microseconds),
            leeway: .milliseconds(50))
        timer.setEventHandler { [weak self] in
            guard let self else { return }
            self.retryTimer = nil
            self.connectNextAttempt()
        }
        retryTimer = timer
        timer.resume()
    }

    private func send(_ data: Data, reportFailure: Bool = true) {
        guard let connection else { return }
        connection.send(
            content: data,
            completion: .contentProcessed { error in
                // A failed ping must not produce a line per second; the connection
                // state handler reports the outage once.
                if reportFailure, let error {
                    log("send failed: \(error)")
                }
            })
    }

    private func sendHello() {
        guard !sentHello else { return }
        sentHello = true
        send(
            OPV1Packet.hello(
                codec: .hevc, width: width, height: height,
                fps: fps, bitrate: bitrate
            ).encoded)
        log("hello sent \(width)x\(height)@\(fps) \(bitrate) kbps")
    }

    /// One ping per second while connected. The tick also upgrades a connection
    /// that has stayed up for five seconds back to the one-second backoff.
    private func startPings() {
        stopPings()
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(
            deadline: .now() + .seconds(1),
            repeating: .seconds(1),
            leeway: .milliseconds(50))
        timer.setEventHandler { [weak self] in
            guard let self, self.policy.pingsAllowed, self.connection != nil else { return }
            let now = monotonicMicroseconds()
            _ = self.policy.connectionStable(at: now)
            let payload = PingPayload(clientSendMicroseconds: now).encoded
            self.send(OPV1Packet(type: .ping, payload: payload).encoded, reportFailure: false)
        }
        pingTimer = timer
        timer.resume()
    }

    private func stopPings() {
        pingTimer?.cancel()
        pingTimer = nil
    }

    func sendKey(down: Bool, keysym: UInt32) {
        send(OPV1Packet.key(down: down, keysym: keysym).encoded)
    }

    func sendMouse(
        x: UInt16,
        y: UInt16,
        buttons: UInt8,
        action: UInt8,
        scrollX: Int16 = 0,
        scrollY: Int16 = 0
    ) {
        send(
            OPV1Packet.mouse(
                x: x, y: y, buttons: buttons, action: action,
                scrollX: scrollX, scrollY: scrollY
            ).encoded)
    }

    /// Sends the shared control command 1, but only while the connection is
    /// ready. The renderer's policy has already rate-limited the request.
    private func requestKeyframe() {
        queue.async { [weak self] in
            guard let self, self.policy.pingsAllowed, self.connection != nil else { return }
            let packet = OPV1Packet.control(ControlCommand.requestKeyframe.rawValue)
            self.send(packet.encoded, reportFailure: false)
        }
    }

    private func receive(from activeConnection: NWConnection) {
        activeConnection.receive(
            minimumIncompleteLength: 1,
            maximumLength: 1 << 20
        ) { [weak self, weak activeConnection] data, _, complete, error in
            guard let self, let activeConnection,
                self.connection === activeConnection
            else { return }
            if let data, !data.isEmpty {
                let arrivalUs = monotonicMicroseconds()
                do {
                    for arrival in try self.framer.append(
                        data, receivedAtMicroseconds: arrivalUs)
                    {
                        self.latency.recordReceive(arrival.receiveMicroseconds)
                        self.handlePacket(arrival.packet)
                    }
                } catch {
                    self.fail(
                        activeConnection, error: error,
                        message: "OPV1 framing failed: \(error)")
                    return
                }
            }
            if let error {
                self.fail(
                    activeConnection, error: error,
                    message: "receive failed: \(error)")
                return
            }
            if complete {
                self.fail(
                    activeConnection, error: nil,
                    message: "host closed the TCP stream")
                return
            }
            self.receive(from: activeConnection)
        }
    }

    private func handlePacket(_ packet: OPV1Packet) {
        switch packet.type {
        case .helloAck:
            // The shared parser enforces the 21-byte minimum and accepts the
            // legacy 24-byte and 41-byte (nonce) forms (D-07).
            do {
                let stream = try StreamDescription(ack: packet.payload)
                log("hello ack codec=\(stream.codec.rawValue) \(stream.width)x\(stream.height)@\(stream.fps) transport=\(stream.transport)")
                renderer.resetForNewSession()
                renderer.configure(width: Int(stream.width), height: Int(stream.height), fps: Int(stream.fps))
                onVideoSize?(Int(stream.width), Int(stream.height))
            } catch {
                log("hello ack rejected: \(error)")
            }
        case .video:
            do {
                let frame = try VideoAccessUnit(payload: packet.payload, flags: packet.flags)
                renderer.push(accessUnit: frame.data, ptsUs: frame.ptsMicroseconds, keyframe: frame.isKeyframe)
            } catch {
                log("video packet dropped: \(error)")
            }
        case .pong:
            // A short pong is ignored rather than fatal (D-13). The echoed
            // client timestamp makes this a complete NTP sample.
            if let pong = PongEvent(payload: packet.payload) {
                latency.recordPong(pong, receivedAtUs: monotonicMicroseconds())
            }
        case .timing:
            if let timing = TimingPayload(payload: packet.payload) {
                latency.recordTiming(timing, receivedAtUs: monotonicMicroseconds())
            }
        default:
            // Unknown types and unimplemented extensions are ignored.
            break
        }
    }

    private static func failureReason(_ error: Error?) -> ReconnectFailureReason {
        guard let error = error as? NWError else { return .other }
        switch error {
        case .posix(let code):
            switch code {
            case .ENETDOWN: return .networkDown
            case .EHOSTUNREACH: return .hostUnreachable
            default: return .other
            }
        default:
            return .other
        }
    }
}

private final class NativeRenderer {
    private let displayLayer = AVSampleBufferDisplayLayer()
    private let queue = DispatchQueue(label: "orchard.native.video")
    private var formatDescription: CMVideoFormatDescription?
    private var decompressionSession: VTDecompressionSession?
    private var loggedHardwareStatus = false
    private let latency: ClientLatency
    /// Guards the recovery policy and the one-time hardware log; the decode
    /// output handler runs on VideoToolbox's thread, not the renderer queue.
    private let stateLock = NSLock()
    private var recovery = DecodeRecoveryPolicy()
    /// Set by HostConnection; called on the renderer queue when the policy asks
    /// for a keyframe. The connection layer checks readiness again.
    var onKeyframeRequest: (() -> Void)?
    /// Diagnostic fault injection (`ORCHARD_FAULT_DROP_FRAMES`): drop this many
    /// consecutive non-key access units once per 10 s before the decoder.
    private let faultDropCount: Int
    private var faultDropsRemaining = 0
    private var lastFaultDropUs: UInt64 = 0
    private var fps: Int = 120
    private var frames: UInt64 = 0
    private var keyframes: UInt64 = 0
    private var lastLog = Date()

    init(latency: ClientLatency) {
        self.latency = latency
        let rawFaults = ProcessInfo.processInfo.environment["ORCHARD_FAULT_DROP_FRAMES"] ?? ""
        self.faultDropCount = min(max(Int(rawFaults) ?? 0, 0), 600)
        displayLayer.videoGravity = .resizeAspect
        displayLayer.backgroundColor = NSColor.black.cgColor
        displayLayer.isOpaque = true
        if faultDropCount > 0 {
            log("fault injection enabled: drop \(faultDropCount) non-key access units every 10 s")
        }
    }

    deinit {
        if let session = decompressionSession {
            VTDecompressionSessionInvalidate(session)
        }
    }

    func attach(to view: NSView) {
        view.wantsLayer = true
        view.layer = CALayer()
        view.layer?.backgroundColor = NSColor.black.cgColor
        displayLayer.frame = view.bounds
        view.layer?.addSublayer(displayLayer)
    }

    func layout(in view: NSView) {
        displayLayer.frame = view.bounds
    }

    func configure(width: Int, height: Int, fps: Int) {
        self.fps = max(1, fps)
        log("renderer configured \(width)x\(height)@\(fps)")
    }

    /// Drops decoder/session state before a new stream starts, so a reconnect
    /// or a display switch waits for the new keyframe instead of feeding the
    /// old format description.
    func resetForNewSession() {
        queue.async { [weak self] in
            guard let self else { return }
            if let session = self.decompressionSession {
                VTDecompressionSessionInvalidate(session)
                self.decompressionSession = nil
            }
            self.formatDescription = nil
            self.withRecovery { $0.resetForNewSession() }
            self.displayLayer.flush()
        }
    }

    /// Tracks the TCP connection state for the decode-recovery policy: no
    /// keyframe request is sent while disconnected.
    func setConnectionReady(_ ready: Bool) {
        withRecovery { $0.setConnected(ready) }
    }

    private struct RecoveryCounters {
        let errors: Int
        let requests: Int
        let recoveries: Int
        let dropped: Int
    }

    private func withRecovery<T>(_ body: (inout DecodeRecoveryPolicy) -> T) -> T {
        stateLock.lock()
        defer { stateLock.unlock() }
        return body(&recovery)
    }

    func push(accessUnit: Data, ptsUs: UInt64, keyframe: Bool) {
        queue.async { [weak self] in
            guard let self else { return }
            let now = monotonicMicroseconds()
            let frame = self.withRecovery { $0.videoFrame(isKeyframe: keyframe, at: now) }
            if let recovered = frame.recoveredAfterMicroseconds {
                let status = frame.lastStatus.map(String.init) ?? "unknown"
                log(
                    "decode failed (\(status)) x \(frame.burstFailures), requested keyframe "
                        + "\(frame.burstRequests)x, recovered after \(recovered / 1_000) ms")
            }
            if frame.decision == .dropWaitingForKeyframe {
                self.logStats()
                return
            }
            if self.shouldInjectFault(now: now, keyframe: keyframe) {
                self.logStats()
                return
            }
            let nals = (keyframe || self.frames == 0) ? splitAnnexB(accessUnit) : []
            if self.frames == 0 {
                log("first video frame bytes=\(accessUnit.count) nals=\(nals.count) key=\(keyframe)")
            }
            if keyframe || self.frames == 0 {
                guard !nals.isEmpty else { return }
            }

            if keyframe {
                self.keyframes += 1
                if self.formatDescription == nil {
                    self.buildFormatDescription(from: nals)
                }
            }
            guard let format = self.formatDescription else {
                return
            }

            guard let avcc = try? AnnexB.makeAVCCBlockBuffer(accessUnit, codec: .hevc) else {
                log("AVCC block buffer conversion failed")
                return
            }
            let (blockBuffer, encodedSize) = avcc

            var timing = CMSampleTimingInfo(
                duration: CMTime(value: 1, timescale: CMTimeScale(self.fps)),
                presentationTimeStamp: CMTime(value: Int64(ptsUs), timescale: 1_000_000),
                decodeTimeStamp: .invalid
            )
            var sampleSize = encodedSize
            var sampleBuffer: CMSampleBuffer?
            let sampleStatus = CMSampleBufferCreateReady(
                allocator: kCFAllocatorDefault,
                dataBuffer: blockBuffer,
                formatDescription: format,
                sampleCount: 1,
                sampleTimingEntryCount: 1,
                sampleTimingArray: &timing,
                sampleSizeEntryCount: 1,
                sampleSizeArray: &sampleSize,
                sampleBufferOut: &sampleBuffer
            )
            guard sampleStatus == noErr, let sampleBuffer else {
                log("CMSampleBufferCreateReady failed: \(sampleStatus)")
                return
            }
            CMSetAttachment(
                sampleBuffer,
                key: kCMSampleAttachmentKey_DisplayImmediately as CFString,
                value: kCFBooleanTrue,
                attachmentMode: 1
            )
            self.frames += 1
            if self.frames <= 3 {
                log("frame \(self.frames - 1) encoded=\(encodedSize) pts=\(ptsUs)")
            }
            if let session = self.decompressionSession {
                self.decode(session: session, sampleBuffer: sampleBuffer)
            } else {
                self.enqueueCompressed(sampleBuffer)
            }
            self.logStats()
        }
    }

    /// Diagnostic-only: drops N consecutive non-key access units before the
    /// decoder at most once per 10 s, to provoke reference loss. Off unless
    /// `ORCHARD_FAULT_DROP_FRAMES` is set to a positive number.
    private func shouldInjectFault(now: UInt64, keyframe: Bool) -> Bool {
        guard faultDropCount > 0 else { return false }
        if keyframe {
            faultDropsRemaining = 0
            return false
        }
        if faultDropsRemaining > 0 {
            faultDropsRemaining -= 1
            return true
        }
        guard lastFaultDropUs == 0 || now &- lastFaultDropUs >= 10_000_000 else {
            return false
        }
        lastFaultDropUs = now
        faultDropsRemaining = faultDropCount - 1
        log("fault injection: dropping \(faultDropCount) non-key access units")
        return true
    }

    /// Decodes with VideoToolbox so `decode_us` is a real measurement. The
    /// display layer receives decoded NV12 frames. A decode error enters the
    /// recovery policy and drops access units until the requested keyframe;
    /// the compressed fallback is used only when no decoder could be created.
    private func decode(
        session: VTDecompressionSession,
        sampleBuffer: CMSampleBuffer
    ) {
        let submitUs = monotonicMicroseconds()
        var infoFlags: VTDecodeInfoFlags = []
        let status = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: sampleBuffer,
            flags: [],
            infoFlagsOut: &infoFlags
        ) { [weak self] status, _, imageBuffer, presentationTime, _ in
            guard let self else { return }
            let finishedUs = monotonicMicroseconds()
            let decodeUs = finishedUs >= submitUs ? finishedUs - submitUs : 0
            guard status == noErr, let imageBuffer else {
                self.recordDecodeFailure(status: status)
                return
            }
            self.logHardwareStatus(session)
            self.latency.recordDecode(UInt32(clamping: decodeUs))
            self.present(imageBuffer, presentationTime: presentationTime)
        }
        if status != noErr {
            recordDecodeFailure(status: status)
        }
    }

    /// One policy update per failure; only the policy decides when a keyframe
    /// request is due, so a burst cannot send one request per frame.
    private func recordDecodeFailure(status: OSStatus) {
        let action = withRecovery {
            $0.decodeFailed(at: monotonicMicroseconds(), status: Int32(status))
        }
        if action.requestKeyframe {
            onKeyframeRequest?()
        }
    }

    private func present(_ imageBuffer: CVImageBuffer, presentationTime: CMTime) {
        var imageFormat: CMVideoFormatDescription?
        guard
            CMVideoFormatDescriptionCreateForImageBuffer(
                allocator: kCFAllocatorDefault,
                imageBuffer: imageBuffer,
                formatDescriptionOut: &imageFormat) == noErr,
            let imageFormat
        else { return }
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: presentationTime,
            decodeTimeStamp: .invalid)
        var sampleBuffer: CMSampleBuffer?
        guard
            CMSampleBufferCreateReadyWithImageBuffer(
                allocator: kCFAllocatorDefault,
                imageBuffer: imageBuffer,
                formatDescription: imageFormat,
                sampleTiming: &timing,
                sampleBufferOut: &sampleBuffer) == noErr,
            let sampleBuffer
        else { return }
        CMSetAttachment(
            sampleBuffer,
            key: kCMSampleAttachmentKey_DisplayImmediately as CFString,
            value: kCFBooleanTrue,
            attachmentMode: 1)
        queue.async { [weak self] in
            guard let self else { return }
            let startUs = monotonicMicroseconds()
            self.displayLayer.enqueue(sampleBuffer)
            let endUs = monotonicMicroseconds()
            self.latency.recordPresent(
                UInt32(clamping: endUs >= startUs ? endUs - startUs : 0))
            self.checkLayer()
        }
    }

    private func enqueueCompressed(_ sampleBuffer: CMSampleBuffer) {
        queue.async { [weak self] in
            guard let self else { return }
            self.displayLayer.enqueue(sampleBuffer)
            self.checkLayer()
        }
    }

    private func checkLayer() {
        if displayLayer.status == .failed {
            log("AVSampleBufferDisplayLayer failed: \(String(describing: displayLayer.error))")
            displayLayer.flushAndRemoveImage()
        }
    }

    private func logStats() {
        let now = Date()
        guard now.timeIntervalSince(lastLog) >= 1.0 else { return }
        let counters = withRecovery {
            RecoveryCounters(
                errors: $0.totalDecodeFailures,
                requests: $0.totalKeyframeRequests,
                recoveries: $0.totalRecoveries,
                dropped: $0.droppedFrames)
        }
        log("frames=\(frames) keyframes=\(keyframes) layerStatus=\(displayLayer.status.rawValue)")
        log(
            "decode_errors=\(counters.errors) keyframe_requests=\(counters.requests) "
                + "decode_recoveries=\(counters.recoveries) decode_dropped=\(counters.dropped)")
        log(latency.summary())
        lastLog = now
    }

    private func buildFormatDescription(from nals: [NalUnit]) {
        let selected = nals.filter { $0.type == 32 || $0.type == 33 || $0.type == 34 }
        guard selected.contains(where: { $0.type == 32 }),
            selected.contains(where: { $0.type == 33 }),
            selected.contains(where: { $0.type == 34 })
        else {
            log("keyframe has no VPS/SPS/PPS")
            return
        }
        var allocations: [UnsafeMutablePointer<UInt8>] = []
        defer { for pointer in allocations { pointer.deallocate() } }
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        for nal in selected {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: nal.data.count)
            nal.data.copyBytes(to: pointer, count: nal.data.count)
            allocations.append(pointer)
            pointers.append(UnsafePointer(pointer))
            sizes.append(nal.data.count)
        }
        var format: CMVideoFormatDescription?
        let status = pointers.withUnsafeBufferPointer { pointerBuffer in
            sizes.withUnsafeBufferPointer { sizeBuffer in
                guard let pointers = pointerBuffer.baseAddress, let sizes = sizeBuffer.baseAddress else {
                    return OSStatus(-1)
                }
                return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    allocator: kCFAllocatorDefault,
                    parameterSetCount: selected.count,
                    parameterSetPointers: pointers,
                    parameterSetSizes: sizes,
                    nalUnitHeaderLength: 4,
                    extensions: nil,
                    formatDescriptionOut: &format
                )
            }
        }
        if status == noErr, let format {
            self.formatDescription = format
            log("HEVC format description created")
            self.createDecompressionSession(format: format)
        } else {
            log("CMVideoFormatDescriptionCreateFromHEVCParameterSets failed: \(status)")
        }
    }

    private func createDecompressionSession(format: CMVideoFormatDescription) {
        if let previous = decompressionSession {
            VTDecompressionSessionInvalidate(previous)
            decompressionSession = nil
        }
        stateLock.lock()
        loggedHardwareStatus = false
        stateLock.unlock()
        var session: VTDecompressionSession?
        // NV12 (420v) avoids VideoToolbox's BGRA colour-conversion copy. The
        // offline profile measured 3.3 ms p50 with BGRA vs 1.5 ms with 420v at
        // 1080p60; AVSampleBufferDisplayLayer accepts NV12 directly.
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]
        let status = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: format,
            decoderSpecification: nil,
            imageBufferAttributes: attributes as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &session)
        guard status == noErr, let session else {
            log("VTDecompressionSessionCreate failed: \(status); display layer decodes")
            return
        }
        _ = VTSessionSetProperty(
            session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        decompressionSession = session
        logHardwareStatus(session)
        log("VideoToolbox decode session ready (420v NV12, realtime)")
    }

    /// Logs once whether VideoToolbox chose the hardware decoder. The property
    /// can be unavailable until the first frame, so decode() retries it. The
    /// callback can run on VideoToolbox's thread, so the flag is locked.
    private func logHardwareStatus(_ session: VTDecompressionSession) {
        stateLock.lock()
        let alreadyLogged = loggedHardwareStatus
        stateLock.unlock()
        guard !alreadyLogged else { return }
        // Form the out-pointer explicitly: passing `&optionalAnyObject`
        // directly triggers Swift's raw-pointer diagnostic.
        let valuePointer = UnsafeMutablePointer<CFTypeRef?>.allocate(capacity: 1)
        valuePointer.initialize(to: nil)
        defer {
            valuePointer.deinitialize(count: 1)
            valuePointer.deallocate()
        }
        let status = VTSessionCopyProperty(
            session,
            key: kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder as CFString,
            allocator: kCFAllocatorDefault,
            valueOut: valuePointer)
        guard status == noErr, let value = valuePointer.pointee else { return }
        let hardware: Bool?
        if let number = value as? NSNumber {
            hardware = number.boolValue
        } else if let flag = value as? Bool {
            hardware = flag
        } else {
            hardware = nil
        }
        guard let hardware else { return }
        stateLock.lock()
        let shouldLog = !loggedHardwareStatus
        loggedHardwareStatus = true
        stateLock.unlock()
        guard shouldLog else { return }
        log("VideoToolbox decoder: \(hardware ? "hardware" : "software")")
    }
}

private final class VideoView: NSView {
    let latency: ClientLatency
    let renderer: NativeRenderer
    var streamWidth = 2560
    var streamHeight = 1440
    var mouseHandler: ((UInt16, UInt16, UInt8, UInt8, Int16, Int16) -> Void)?
    var keyHandler: ((Bool, UInt32) -> Void)?
    private var buttons: UInt8 = 0
    private var trackingArea: NSTrackingArea?

    override init(frame frameRect: NSRect) {
        let latency = ClientLatency()
        self.latency = latency
        self.renderer = NativeRenderer(latency: latency)
        super.init(frame: frameRect)
        renderer.attach(to: self)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var acceptsFirstResponder: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea {
            removeTrackingArea(trackingArea)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.activeInKeyWindow, .mouseMoved, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    override func layout() {
        super.layout()
        renderer.layout(in: self)
    }

    private func remotePoint(for event: NSEvent) -> (UInt16, UInt16)? {
        guard streamWidth > 0, streamHeight > 0, bounds.width > 0, bounds.height > 0 else {
            return nil
        }
        let scale = min(bounds.width / CGFloat(streamWidth), bounds.height / CGFloat(streamHeight))
        let shownWidth = CGFloat(streamWidth) * scale
        let shownHeight = CGFloat(streamHeight) * scale
        let originX = (bounds.width - shownWidth) / 2
        let originY = (bounds.height - shownHeight) / 2
        let point = convert(event.locationInWindow, from: nil)
        let nx = (point.x - originX) / max(1, shownWidth)
        let ny = (point.y - originY) / max(1, shownHeight)
        guard nx >= 0, nx <= 1, ny >= 0, ny <= 1 else {
            return nil
        }
        let x = UInt16((nx * CGFloat(streamWidth)).rounded().clamped(to: 0...CGFloat(streamWidth)))
        let y = UInt16(((1 - ny) * CGFloat(streamHeight)).rounded().clamped(to: 0...CGFloat(streamHeight)))
        return (x, y)
    }

    private var mouseLogCount = 0

    private func send(event: NSEvent, action: UInt8) {
        guard let (x, y) = remotePoint(for: event) else { return }
        if mouseLogCount < 8 {
            log("mouse action=\(action) \(x),\(y) buttons=\(buttons)")
            mouseLogCount += 1
        }
        mouseHandler?(x, y, buttons, action, 0, 0)
    }

    private func buttonBit(for event: NSEvent) -> UInt8 {
        switch event.buttonNumber {
        case 0: return 1
        case 1: return 2
        default: return 4
        }
    }

    override func mouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event: event, action: 1)
    }

    override func mouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event: event, action: 2)
    }

    override func rightMouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event: event, action: 1)
    }

    override func rightMouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event: event, action: 2)
    }

    override func otherMouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event: event, action: 1)
    }

    override func otherMouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event: event, action: 2)
    }

    override func mouseMoved(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func mouseDragged(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func rightMouseDragged(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func otherMouseDragged(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func scrollWheel(with event: NSEvent) {
        guard let (x, y) = remotePoint(for: event) else { return }
        let scrollX = Int16(event.scrollingDeltaX.rounded().clamped(to: -32768...32767))
        let scrollY = Int16(event.scrollingDeltaY.rounded().clamped(to: -32768...32767))
        mouseHandler?(x, y, buttons, 3, scrollX, scrollY)
    }

    private func keysym(for event: NSEvent) -> UInt32? {
        switch event.keyCode {
        case 36: return 0xff0d  // Return
        case 48: return 0xff09  // Tab
        case 51: return 0xff08  // Backspace
        case 53: return 0xff1b  // Escape
        case 76: return 0xff8d  // Keypad Enter
        case 117: return 0xffff  // Forward Delete
        case 114: return 0xff63  // Insert / Help
        case 115: return 0xff50  // Home
        case 119: return 0xff57  // End
        case 116: return 0xff55  // Page Up
        case 121: return 0xff56  // Page Down
        case 123: return 0xff51  // Left
        case 124: return 0xff53  // Right
        case 125: return 0xff54  // Down
        case 126: return 0xff52  // Up
        case 122: return 0xffbe  // F1
        case 120: return 0xffbf  // F2
        case 99: return 0xffc0  // F3
        case 118: return 0xffc1  // F4
        case 96: return 0xffc2  // F5
        case 97: return 0xffc3  // F6
        case 98: return 0xffc4  // F7
        case 100: return 0xffc5  // F8
        case 101: return 0xffc6  // F9
        case 109: return 0xffc7  // F10
        case 103: return 0xffc8  // F11
        case 111: return 0xffc9  // F12
        case 56, 60: return 0xffe1  // Shift
        case 59, 62: return 0xffe3  // Control
        case 58, 61: return 0xffe9  // Option
        case 55, 54: return 0xffe7  // Command -> Meta
        default:
            guard let scalar = event.charactersIgnoringModifiers?.unicodeScalars.first else {
                return nil
            }
            return scalar.value
        }
    }

    private var keyLogCount = 0

    override func keyDown(with event: NSEvent) {
        guard let keysym = keysym(for: event) else { return }
        if keyLogCount < 8 {
            log("key down keysym=\(String(format: "0x%04x", keysym))")
            keyLogCount += 1
        }
        keyHandler?(true, keysym)
    }

    override func keyUp(with event: NSEvent) {
        guard let keysym = keysym(for: event) else { return }
        keyHandler?(false, keysym)
    }

    override func flagsChanged(with event: NSEvent) {
        let down: Bool
        switch event.keyCode {
        case 56, 60:
            down = event.modifierFlags.contains(.shift)
        case 59, 62:
            down = event.modifierFlags.contains(.control)
        case 58, 61:
            down = event.modifierFlags.contains(.option)
        case 55, 54:
            down = event.modifierFlags.contains(.command)
        default:
            return
        }
        guard let keysym = keysym(for: event) else { return }
        keyHandler?(down, keysym)
    }
}

extension Comparable {
    fileprivate func clamped(to range: ClosedRange<Self>) -> Self {
        min(max(self, range.lowerBound), range.upperBound)
    }
}

private final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: NSWindow!
    private var connection: HostConnection!
    private var view: VideoView!

    func applicationDidFinishLaunching(_ notification: Notification) {
        let args = CommandLine.arguments
        let host = args.count > 1 ? args[1] : "192.168.1.5"
        let port = UInt16(args.count > 2 ? args[2] : "5901") ?? 5901
        let width = UInt16(args.count > 3 ? args[3] : "2560") ?? 2560
        let height = UInt16(args.count > 4 ? args[4] : "1440") ?? 1440
        let fps = UInt16(args.count > 5 ? args[5] : "120") ?? 120
        let bitrate = UInt32(args.count > 6 ? args[6] : "80000") ?? 80000

        let content = NSRect(x: 0, y: 0, width: 1280, height: 800)
        window = NSWindow(
            contentRect: content,
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "OrchardPane Native Video — \(host):\(port)"
        view = VideoView(frame: content)
        window.contentView = view
        window.isRestorable = false
        window.acceptsMouseMovedEvents = true
        window.center()
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(view)
        NSApp.activate(ignoringOtherApps: true)
        log("window visible=\(window.isVisible) frame=\(window.frame)")

        connection = HostConnection(
            host: host,
            port: port,
            width: width,
            height: height,
            fps: fps,
            bitrate: bitrate,
            renderer: view.renderer,
            latency: view.latency
        )
        view.mouseHandler = { [weak self] x, y, buttons, action, scrollX, scrollY in
            self?.connection.sendMouse(
                x: x,
                y: y,
                buttons: buttons,
                action: action,
                scrollX: scrollX,
                scrollY: scrollY
            )
        }
        view.keyHandler = { [weak self] down, keysym in
            self?.connection.sendKey(down: down, keysym: keysym)
        }
        connection.onVideoSize = { [weak self] width, height in
            self?.view.streamWidth = width
            self?.view.streamHeight = height
        }
        connection.start()
        log("native client starting \(host):\(port)")
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
        true
    }

    func applicationShouldSaveApplicationState(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldRestoreApplicationState(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        log("last window closed")
        return true
    }

    func applicationWillTerminate(_ notification: Notification) {
        log("application terminating")
        connection?.shutdown()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        log("application should terminate")
        return .terminateNow
    }
}

private let app = NSApplication.shared
private let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
