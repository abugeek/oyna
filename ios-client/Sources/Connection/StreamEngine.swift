import Foundation
import OynaStreamCore
import OynaRender
import OSLog
import Synchronization

struct ManualReconnect: Error, Sendable {
    let summary: String
}

actor StreamEngine {
    let transport: HostTransport
    private let settings: ConnectionSettings
    private var udp: UDPTransport?
    private var receiver: OYN2Receiver?
    private var udpSessionID: UInt32 = 0
    private var decoder: VideoDecoder?
    private var streamDescription: StreamDescription?
    private var closed = false
    private var allowsReconfigure = false
    private var lastPacket = ProcessInfo.processInfo.systemUptime
    private var watchdog = StreamWatchdog()
    private var videoPaused = false
    private var lastVideo = ProcessInfo.processInfo.systemUptime
    private var lastKeyframeRequest: Double = 0
    private var lastDecoderReset: Double = 0
    private var lastReport = ProcessInfo.processInfo.systemUptime
    private var lastFrameCount = 0
    private var lastBytes: UInt64 = 0
    private var videoBytes: UInt64 = 0
    private var lastVideoBytes: UInt64 = 0
    private var decodeSamples: [Double] = []
    private var decodeTotal: Double = 0
    private var decodeCount = 0
    private var consecutiveErrors = 0
    private var metrics = StreamMetrics()
    private var constrained = false
    private var supportsFrameRateControl = false
    private var quality: QualityController
    private var lastPing: UInt64 = 0
    private var pingAnswered = true
    private var lastMissedFrames = 0
    private let reconnecting: Bool
    private let oneOff: Bool
    private var audioEnabled: Bool
    private var speakerMuteHost: Bool
    private var hostAudioCodecs: [String]?
    private var mediaToken: Data?
    /// Per-session TLS exporter nonce; the host's UDP key depends on it.
    private var mediaNonce: Data?
    /// Second copies of the previous tick's sealed UDP NACKs. Uplink loss is
    /// bursty, so each goes out twice 5-10 ms apart; the host drops whichever
    /// copy arrives second as a replay.
    private var uplinkResends: [Data] = []
    private var policy: StreamPolicyBridge?
    private var policyActive = false
    private var lastPolicyDropped = 0
    private var pendingManualReconnect: String?
    private var policyTargetFPS: Int
    private var policyTargetBitrateKbps: Int
    private var inboxUDPDrops = 0
    private var lastSentFPS: Int?
    private let policyLogger = Logger(subsystem: "oyna.abugeek.mobile", category: "policy")

    init(settings: ConnectionSettings, legacyCode: String? = nil,
         policyCapabilities: PolicyCapabilities? = nil,
         policyIntent: StreamIntent = .balanced, policyActive: Bool = false,
         policyStartMode: PolicyMode? = nil, reconnecting: Bool = false,
         oneOff: Bool = false) throws {
        self.settings = settings
        self.reconnecting = reconnecting
        self.oneOff = oneOff
        transport = try HostTransport(settings: settings, legacyCode: legacyCode, oneOff: oneOff, streaming: true)
        quality = QualityController(bitrate: settings.bitrate)
        audioEnabled = settings.audioOutput.playsOnClient
        speakerMuteHost = settings.audioOutput.mutesHost
        policyTargetFPS = settings.fps
        policyTargetBitrateKbps = settings.bitrate
        mediaToken = nil
        mediaNonce = nil
        if let policyCapabilities,
           policyActive || ProcessInfo.processInfo.arguments.contains("--policy-shadow"),
           let bridge = StreamPolicyBridge(
               capabilities: policyCapabilities,
               intent: policyIntent,
               startMode: policyStartMode,
               nowMS: UInt64(ProcessInfo.processInfo.systemUptime * 1000)) {
            policy = bridge
            self.policyActive = policyActive
        }
    }

    /// Tells the policy which mode the session is in (Phase 3 plan 02 M2).
    ///
    /// Game mode asks for `Latency`: frame rate over resolution, and the
    /// smallest bitrate that keeps the picture. Desk mode goes back to the
    /// person's own choice. The decision is applied the same way a measurement
    /// is, so the switch costs no reconnect.
    func setMode(_ mode: SessionModeFfi) async throws {
        guard let policy else { return }
        let intent: StreamIntent = mode == .game ? .latency : settings.intent
        guard let decision = policy.setIntent(intent) else { return }
        metrics.policyMode = decision.mode.summary
        metrics.policyReason = decision.reason
        policyLogger.info(
            "policy intent \(String(describing: intent), privacy: .public) for \(mode == .game ? "game" : "desk", privacy: .public) mode")
        guard policyActive else { return }
        if decision.mode.fps != policyTargetFPS {
            policyTargetFPS = decision.mode.fps
            await applyFrameRateConstraint()
        }
        let kbps = decision.mode.bitrateCapBPS / 1_000
        if kbps < policyTargetBitrateKbps {
            policyTargetBitrateKbps = kbps
            try await transport.send([.control(2, value: UInt32(kbps))])
        }
    }

    private var startup: FirstFrameTrace?

    func run(callbacks: StreamCallbacks, startup: FirstFrameTrace? = nil) async throws {
        self.startup = startup?.pending == true ? startup : nil
        self.startup?.mark(.open)
        DebugLog.write("engine run start")
        do {
            // Bind the local receive port while opening the TLS channel. No
            // peer is contacted over UDP and no media is consumed until the
            // authenticated session has negotiated its keys and transport.
            let opened = ContinuousClock.now
            let listener = settings.udp ? try UDPTransport() : nil
            self.udp = listener
            async let boundPort = listener?.open()
            try await transport.open(reconnecting: reconnecting)
            let authenticated = ContinuousClock.now
            let sessionID = UInt32.random(in: 1...UInt32.max)
            udpSessionID = sessionID
            if let token = await transport.legacyToken() {
                mediaToken = token
            } else if let secrets = await transport.sessionSecrets() {
                mediaToken = secrets.mediaSecret
                mediaNonce = secrets.nonce
            }
            // Every path here is TLS: device sessions and long codes both
            // provide the exporter key. Refuse an unauthenticated transport
            // rather than send a plaintext hello or unsealed UDP (SEC1).
            guard mediaToken != nil else { throw ClientError.insecureHost }
            let udpPort = try await boundPort ?? 0
            try Task.checkCancellation()
            guard !closed else { throw CancellationError() }
            if udpPort != 0 {
                receiver = try OYN2Receiver(
                    sessionID: sessionID,
                    token: mediaToken,
                    nonce: mediaNonce
                )
            }
            try await transport.send([.hello(codec: settings.codec, width: UInt16(settings.width),
                height: UInt16(settings.height), fps: UInt16(settings.fps), bitrate: UInt32(settings.bitrate),
                quality: UInt8(settings.quality), udpPort: udpPort, sessionID: sessionID,
                codecMask: settings.codec.mask,
                // The receiver above is keyed with the session nonce, so the
                // host has to seal with it too.
                flags: udpPort != 0 && mediaNonce != nil ? OYN1Packet.helloSessionKeys : 0)])
            if self.startup != nil {
                func elapsedUS(_ end: ContinuousClock.Instant) -> Int64 {
                    let elapsed = (end - opened).components
                    return elapsed.seconds * 1_000_000 + elapsed.attoseconds / 1_000_000_000_000
                }
                DebugLog.write("oyna_negotiation platform=ios auth_us=\(elapsedUS(authenticated)) hello_us=\(elapsedUS(.now))")
            }
            let connectedAt = ProcessInfo.processInfo.systemUptime
            lastPacket = connectedAt
            lastVideo = connectedAt
            lastDecoderReset = connectedAt
            lastReport = connectedAt
            let peerKey = await transport.peerKey()
            let (wakeups, continuation) = AsyncThrowingStream<Void, Error>.makeStream(
                bufferingPolicy: .bufferingNewest(1))
            let inbox = EngineInbox(maxUDPDatagrams: ReceiveQueue.datagramCapacity * 2, wake: {
                continuation.yield(())
            })
            if let peerKey {
                let syncTransport = transport
                Task.detached {
                    let records = CoreDevice.shared.trustRecordsOnce(peerKey: peerKey)
                    guard !records.isEmpty else { return }
                    try? await syncTransport.send(records.map { OYN1Packet(kind: 17, payload: $0) })
                }
            }
            try await withThrowingTaskGroup(of: Void.self) { group in
                group.addTask { [transport] in
                    var framer = OYN1Framer()
                    do {
                        while !Task.isCancelled {
                            let data = try await transport.receive()
                            let arrivedAt = ProcessInfo.processInfo.systemUptime
                            let packets = try framer.append(data)
                            inbox.pushTCP(bytes: data.count, packets: packets, arrivedAt: arrivedAt)
                        }
                    } catch { continuation.finish(throwing: error) }
                }
                // The IDR can beat the TCP ACK. Keep those datagrams in the
                // listener's bounded AsyncStream until handle() has validated
                // the ACK and installed the negotiated decoder.
                var pendingUDP = udp
                let interval: Duration = udpPort == 0 ? .milliseconds(250) : .milliseconds(5)
                group.addTask {
                    do {
                        while !Task.isCancelled {
                            try await Task.sleep(for: interval)
                            inbox.pushTick()
                        }
                    } catch { return }
                }
                var loggedFirstTCP = false
                do {
                    for try await _ in wakeups {
                        try Task.checkCancellation()
                        guard !closed else { throw CancellationError() }
                        while let batch = inbox.drain() {
                            let snapshot = ProcessInfo.processInfo.systemUptime
                            if !batch.tcp.isEmpty {
                                lastPacket = max(lastPacket, batch.tcp.last?.1 ?? lastPacket)
                                metrics.receivedBytes += batch.tcpBytes
                                if !loggedFirstTCP {
                                    loggedFirstTCP = true
                                    DebugLog.write("first packets kinds=\(batch.tcp.map { $0.0.kind })")
                                }
                                for (packet, arrivedAt) in batch.tcp {
                                    try await handle(packet, arrivedAt: arrivedAt, callbacks: callbacks)
                                }
                                if let listener = pendingUDP, streamDescription?.transport == 1 {
                                    pendingUDP = nil
                                    group.addTask {
                                        for await data in listener.datagrams {
                                            if Task.isCancelled { return }
                                            inbox.pushUDP(data)
                                        }
                                    }
                                }
                            }
                            if !batch.udp.isEmpty, streamDescription?.transport == 1 {
                                let now = ProcessInfo.processInfo.systemUptime
                                lastPacket = now
                                for data in batch.udp {
                                    metrics.receivedBytes += UInt64(data.count)
                                    receiver?.ingest(data)
                                }
                                await deliverUDPAudio(callbacks: callbacks)
                                let batchDecoder = decoder
                                let readyFrames = receiver?.frames() ?? []
                                for frame in readyFrames {
                                    let urgentTCP = inbox.drainTCP()
                                    if !urgentTCP.packets.isEmpty {
                                        lastPacket = max(lastPacket, urgentTCP.packets.last?.1 ?? lastPacket)
                                        metrics.receivedBytes += urgentTCP.bytes
                                        for (packet, arrivedAt) in urgentTCP.packets {
                                            try await handle(packet, arrivedAt: arrivedAt, callbacks: callbacks)
                                        }
                                    }
                                    // A display ACK can replace the decoder while draining
                                    // this batch. Never feed old frames into the new decoder.
                                    guard batchDecoder === decoder else { break }
                                    try await decode(frame, callbacks: callbacks)
                                }
                            }
                            inboxUDPDrops = batch.udpDrops
                            metrics.udpQueueDrops = (udp?.drops.value ?? 0) + inboxUDPDrops
                            if batch.tick {
                                try await tick(snapshot: snapshot, callbacks: callbacks)
                            }
                        }
                    }
                } catch {
                    continuation.finish()
                    await close()
                    group.cancelAll()
                    if let summary = pendingManualReconnect {
                        throw ManualReconnect(summary: summary)
                    }
                    // Reached, but closed before it answered: the person there said no.
                    if oneOff, streamDescription == nil, !(error is CancellationError), !(error is WireError) {
                        throw ClientError.notAllowed
                    }
                    throw error
                }
                await close()
                group.cancelAll()
            }
        } catch {
            DebugLog.write("engine error: \(error)")
            await close()
            throw error
        }
    }

    private func handle(_ packet: OYN1Packet, arrivedAt: Double, callbacks: StreamCallbacks) async throws {
        switch packet.kind {
        case 2:
            DebugLog.write("hello ack received len=\(packet.payload.count)")
            guard decoder == nil || allowsReconfigure else { throw WireError.malformed("unexpected helloAck") }
            let reconfiguring = allowsReconfigure
            allowsReconfigure = false
            let stream = try StreamDescription(ack: packet.payload)
            guard stream.transport == 0 || receiver != nil else { throw WireError.malformed("UDP was not requested") }
            if reconfiguring, stream.transport == 1 {
                // The host restarts its UDP sender on a display switch with a
                // new session nonce; a receiver without it derives the wrong
                // key and every datagram is dropped, which looked like the
                // video watchdog firing ~10 s after a display switch.
                receiver = try OYN2Receiver(
                    sessionID: udpSessionID,
                    token: mediaToken,
                    nonce: mediaNonce
                )
                uplinkResends.removeAll()
            }
            startup?.mark(.stream)
            streamDescription = stream
            lastSentFPS = nil
            metrics.displayID = stream.displayID
            let decoder = VideoDecoder(stream: stream)
            decoder.onWarmUp = callbacks.onWarmUp
            self.decoder = decoder
            metrics.transport = if settings.paired && stream.transport == 1 {
                "TLS 1.3 + AES-GCM UDP"
            } else if settings.paired {
                "TLS 1.3"
            } else if stream.transport == 1 {
                "UDP / OYN2"
            } else {
                "TCP"
            }
            lastVideo = ProcessInfo.processInfo.systemUptime
            lastDecoderReset = lastVideo
            // The UDP receiver is ready. Put both controls in one TLS write
            // before main-actor bookkeeping so the host can encode in parallel.
            var controls: [OYN1Packet] = [.control(20)]
            if shouldRequestKeyframe() { controls.append(.control(1)) }
            try await transport.send(controls)
            await callbacks.onStream(stream)
        case 3:
            guard decoder != nil else { throw WireError.malformed("video before helloAck") }
            try await decode(VideoAccessUnit(payload: packet.payload, flags: packet.flags), callbacks: callbacks)
        case 7: try await transport.send([OYN1Packet(kind: 8, payload: packet.payload)])
        case 8:
            if let sent: UInt64 = packet.payload.unsignedBE(0), sent == lastPing {
                let now = UInt64(arrivedAt * 1_000_000)
                pingAnswered = true
                if now >= sent { metrics.rttMilliseconds = Double(now - sent) / 1000 }
            }
        case 12:
            guard packet.payload.count <= 32_768 else { throw WireError.malformed("capabilities length") }
            let features = try JSONDecoder().decode(HostFeatures.self, from: packet.payload)
            guard features.version == 1, features.displays.count <= 32 else { throw WireError.malformed("capabilities version") }
            await callbacks.onFeatures(features)
            await callbacks.onFilesLimits(phoneFilesLimits(capabilities: packet.payload))
            await callbacks.onOffers(
                phoneClipboardSyncOffered(capabilities: packet.payload),
                phoneClipboardPicturesOffered(capabilities: packet.payload),
                phoneSendFilesOffered(capabilities: packet.payload)
            )
            let wakeInterfaces = HostWake.interfaces(fromCapabilities: packet.payload)
            if !wakeInterfaces.isEmpty, let peerKey = await transport.peerKey() {
                // Only a paired host is kept, so a one-off visit leaves nothing behind.
                Task.detached { CoreDevice.shared.storeWake(peerKey: peerKey, interfaces: wakeInterfaces) }
            }
            supportsFrameRateControl = features.frameRateControl == true
            await applyFrameRateConstraint()
            hostAudioCodecs = features.audioCodecs
            if features.audio {
                try await transport.send([
                    .control(26, value: speakerMuteHost ? 1 : 0),
                    .control(21, value: audioControlValue),
                ])
            }
        case 13:
            for audio in try ReceivedAudio.parse(payload: packet.payload) {
                if case .opus = audio { metrics.audioCodec = "opus/tcp" } else { metrics.audioCodec = "pcm" }
                await callbacks.onAudio(audio)
            }
            metrics.audioBuffers += 1
        case 14:
            guard packet.payload.count <= 65_536, let text = String(data: packet.payload, encoding: .utf8) else { throw WireError.malformed("clipboard text") }
            // Flag 0x01: pushed by clipboard sync, not an answer to Fetch.
            if packet.flags & 0x01 != 0 {
                await callbacks.onClipboardSync(text)
            } else {
                await callbacks.onClipboard(text)
            }
        case 55:
            // Checked before anything decodes it: format, bytes and pixels.
            guard phoneClipboardPictureOk(picture: packet.payload) else { return }
            await callbacks.onClipboardPicture(packet.payload, packet.flags & 0x01 != 0)
        case 15:
            await callbacks.onNotice(String(decoding: packet.payload.prefix(2048), as: UTF8.self))
        case 17:
            if (try? CoreDevice.shared.core.applyRecord(record: packet.payload)) != nil {
                await callbacks.onNotice("Trust updated.")
            }
        case 18:
            // A one-off access request: name the device asking and the device
            // it wants before anything is signed. Never approve unseen. The
            // answer waits on a person, so it runs beside the stream instead
            // of holding up the packets behind it.
            let requester: String
            let host: String
            do {
                let info = try CoreDevice.shared.core.describeApprovalRequest(request: packet.payload)
                requester = info.requesterName
                host = info.hostName
            } catch {
                await callbacks.onNotice("Could not read an access request.")
                break
            }
            let request = packet.payload
            let transport = self.transport
            Task {
                guard await callbacks.onApprovalRequest(requester, host) else { return }
                do {
                    let approval = try CoreDevice.shared.core.approve(
                        request: request,
                        permissions: Permissions(
                            view: true, control: true, clipboard: true, files: true
                        )
                    )
                    try await transport.send([OYN1Packet(kind: 19, payload: approval)])
                } catch {
                    await callbacks.onNotice("Could not approve one-off access.")
                }
            }
        case 6:
            // A control command. `SET_MODE` is the only one the viewer acts on
            // here; the rest are the host's answers to things it asked for.
            if let command = packet.setMode { await callbacks.onMode(command) }
        case 20, 22:
            // Files the computer sends to this phone. The shared receiver
            // checks names, sizes, order and free space; this only bounds the
            // packet (a chunk is far below this).
            guard packet.payload.count <= 1 << 20 else { throw WireError.malformed("incoming file length") }
            await callbacks.onIncomingFilePacket(packet.kind, packet.payload)
        case 24 where phoneFilePacketIsIncoming(kind: packet.kind, payload: packet.payload):
            guard packet.payload.count <= 64 else { throw WireError.malformed("file cancel length") }
            await callbacks.onIncomingFilePacket(packet.kind, packet.payload)
        case 21, 23, 24, 25:
            // Answers to a file transfer this phone started; bounded like any
            // control payload, and the shared sender checks the rest.
            guard packet.payload.count <= 64 else { throw WireError.malformed("file answer length") }
            await callbacks.onFilePacket(packet.kind, packet.payload)
        case 40:
            // Which player slot a pad got. A refused pad keeps no number, so a
            // person can see that the fifth controller did not get in.
            if let assign = packet.padAssign { await callbacks.onPadAssign(assign) }
        case 41:
            // Rumble on the TCP path, for a viewer whose UDP input is blocked.
            if let rumble = packet.rumble { await callbacks.onRumble(rumble) }
        default: break
        }
    }

    private func decode(_ frame: VideoAccessUnit, callbacks: StreamCallbacks) async throws {
        guard let decoder else { return }
        if let trace = startup {
            if trace.pending { trace.mark(.video) } else { startup = nil }
        }
        videoBytes += UInt64(frame.data.count)
        let start = ProcessInfo.processInfo.systemUptime
        do {
            guard let image = try decoder.decode(frame) else { return }
            startup?.mark(.decoded)
            let elapsed = (ProcessInfo.processInfo.systemUptime - start) * 1000
            decodeTotal += elapsed
            decodeCount += 1
            decodeSamples.append(elapsed)
            if decodeSamples.count > 120 { decodeSamples.removeFirst() }
            lastVideo = ProcessInfo.processInfo.systemUptime
            metrics.frameCount += 1
            try await callbacks.onFrame(DecodedFrame(
                image: image,
                ptsMicroseconds: frame.ptsMicroseconds,
                count: metrics.frameCount,
                matrix: decoder.colourMatrix, startup: startup
            ))
            consecutiveErrors = 0
        } catch {
            DebugLog.write("decode error: \(error) key=\(frame.isKeyframe) pts=\(frame.ptsMicroseconds) bytes=\(frame.data.count) resets=\(metrics.decoderResets + 1)")
            metrics.droppedFrames += 1
            consecutiveErrors += 1
            metrics.decoderResets += 1
            decoder.reset()
            await callbacks.onNotice(StreamCallbacks.recoveringVideo)
            try await requestKeyframe()
            // A burst of corrupt access units is normal when a few datagrams
            // are lost. Keep the session and keep asking for an IDR; only tear
            // the transport down when nothing has decoded for several seconds.
            // The old five-error threshold reconnected on a 100 ms loss burst.
            if ProcessInfo.processInfo.systemUptime - lastVideo > 5 { throw error }
        }
    }

    private func shouldRequestKeyframe() -> Bool {
        let now = ProcessInfo.processInfo.systemUptime
        guard now - lastKeyframeRequest > 0.5 else { return false }
        lastKeyframeRequest = now
        return true
    }

    private func requestKeyframe() async throws {
        if shouldRequestKeyframe() { try await transport.send([.control(1)]) }
    }

    private func percentile(_ samples: [Double], _ fraction: Double) -> Double {
        guard !samples.isEmpty else { return 0 }
        let sorted = samples.sorted()
        let position = Int((Double(sorted.count - 1) * fraction).rounded())
        return sorted[min(max(position, 0), sorted.count - 1)]
    }

    private func tick(snapshot: Double, callbacks: StreamCallbacks) async throws {
        let now = ProcessInfo.processInfo.systemUptime
        if oneOff, streamDescription == nil {
            // A person is being asked; hosts give them two minutes at most.
            if now - lastPacket > 150 { throw ClientError.timeout }
            return
        }
        switch watchdog.check(snapshot: snapshot, lastPacket: lastPacket, lastVideo: lastVideo, paused: videoPaused) {
        case .none: break
        case .reconnect: throw ClientError.timeout
        case .requestKeyframe:
            try await requestKeyframe()
            if snapshot - lastVideo > 3, snapshot - lastDecoderReset > 3 {
                lastDecoderReset = now
                decoder?.reset()
                await callbacks.onNotice(StreamCallbacks.recoveringVideo)
            }
        }
        if let receiver, streamDescription?.transport == 1 {
            let (keyframe, controls) = receiver.poll()
            let tcpControls = await sendUplink(controls, receiver: receiver)
            if !tcpControls.isEmpty { try await transport.send(tcpControls) }
            // A lost frame breaks only the reference chain. Keep the
            // VideoToolbox session and skip to the next IDR.
            if keyframe { metrics.droppedFrames += 1; decoder?.awaitKeyframe(); try await requestKeyframe() }
            for frame in receiver.frames() { try await decode(frame, callbacks: callbacks) }
            await deliverUDPAudio(callbacks: callbacks)
        }
        guard now - lastReport >= 1 else { return }
        let elapsed = now - lastReport
        metrics.fps = Double(metrics.frameCount - lastFrameCount) / elapsed
        metrics.megabits = Double(metrics.receivedBytes - lastBytes) * 8 / elapsed / 1_000_000
        metrics.videoMegabits = Double(videoBytes - lastVideoBytes) * 8 / elapsed / 1_000_000
        metrics.presentedFPS = metrics.fps
        // Decode is synchronous on this actor, so there is no decoder queue.
        metrics.decodeQueue = 0
        metrics.decodeMilliseconds = decodeCount == 0 ? 0 : decodeTotal / Double(decodeCount)
        if !decodeSamples.isEmpty {
            metrics.decodeP50Milliseconds = percentile(decodeSamples, 0.50)
            metrics.decodeP95Milliseconds = percentile(decodeSamples, 0.95)
        }
        metrics.udpQueueDrops = (udp?.drops.value ?? 0) + inboxUDPDrops
        metrics.skippedFrames = decoder?.skippedFrames ?? metrics.skippedFrames
        let missedFrames = metrics.droppedFrames + metrics.skippedFrames
        // A new decoder restarts its skip count.
        metrics.missedFPS = Double(max(0, missedFrames - lastMissedFrames)) / elapsed
        lastMissedFrames = missedFrames
        // Only a host that has answered before is late; an old one may never answer.
        metrics.unansweredPingMilliseconds = pingAnswered || metrics.rttMilliseconds == 0
            ? 0 : (now - Double(lastPing) / 1_000_000) * 1_000
        if settings.adaptiveQuality, !policyActive, let next = quality.update(
            decodeMilliseconds: metrics.decodeMilliseconds,
            fps: Int(streamDescription?.fps ?? 60),
            constrained: constrained) {
            try await transport.send([.control(2, value: UInt32(next))])
        }
        lastFrameCount = metrics.frameCount
        lastBytes = metrics.receivedBytes
        lastVideoBytes = videoBytes
        lastReport = now
        decodeTotal = 0; decodeCount = 0
        if let stats = receiver?.audioStats(), stats.received > 0 {
            metrics.audioRecoveredFrames = Int(clamping: stats.recovered)
            metrics.audioNacks = Int(clamping: stats.nacks)
        }
        if let policy {
            let delta = metrics.droppedFrames >= lastPolicyDropped
                ? metrics.droppedFrames - lastPolicyDropped : 0
            lastPolicyDropped = metrics.droppedFrames
            let measurements = PolicyMeasurements.current(
                metrics: metrics,
                droppedDelta: UInt32(clamping: delta),
                respectLowPowerMode: settings.respectLowPowerMode
            )
            if let decision = policy.update(measurements: measurements,
                                            nowMS: UInt64(now * 1000)) {
                // The host chooses the final encoded size (the UI says so).
                // A policy request for 1080p against a 720p host must not
                // reconnect for a geometry change; only fps and bitrate are
                // adjusted in-session. Codec is likewise a preference.
                metrics.policyMode = decision.mode.summary
                metrics.policyReason = decision.reason
                if policyActive {
                    if decision.mode.fps != policyTargetFPS {
                        policyTargetFPS = decision.mode.fps
                        await applyFrameRateConstraint()
                    }
                    let kbps = decision.mode.bitrateCapBPS / 1_000
                    if kbps < policyTargetBitrateKbps {
                        policyTargetBitrateKbps = kbps
                        try await transport.send([.control(2, value: UInt32(kbps))])
                    }
                }
                if decision.changed {
                    policyLogger.info("policy \(decision.reason, privacy: .public) \(decision.mode.summary, privacy: .public)")
                }
            }
        }
        await callbacks.onMetrics(metrics)
        lastPing = UInt64(now * 1_000_000)
        pingAnswered = false
        var ping = Data(); ping.appendBE(lastPing)
        try await transport.send([OYN1Packet(kind: 7, payload: ping)])
        if let receiver, streamDescription?.transport == 1 {
            try await transport.send([receiver.report(rtt: UInt32(clamping: Int(metrics.rttMilliseconds)), fps: streamDescription?.fps ?? 60)])
        }
    }

    /// Control 21 value: Opus only when this device decodes it and the host
    /// lists it in capabilities; PCM otherwise (older hosts, older clients).
    private var audioControlValue: UInt32 {
        AudioNegotiation.controlValue(enabled: audioEnabled, clientDecodesOpus: OpusSupport.isAvailable,
                                      hostCodecs: hostAudioCodecs)
    }

    /// Opus frames released in order by the OYN2 jitter buffer.
    private func deliverUDPAudio(callbacks: StreamCallbacks) async {
        guard let receiver, streamDescription?.transport == 1 else { return }
        for frame in receiver.audio() {
            metrics.audioCodec = "opus/udp"
            metrics.audioBuffers += 1
            await callbacks.onAudio(.opus(frame))
        }
    }

    /// Sends NACKs as sealed UDP datagrams when the host advertised the
    /// uplink and the session is paired, and returns the ones that must still
    /// go over TCP. Also sends the second copies queued by the previous tick.
    private func sendUplink(_ controls: [OYN1Packet], receiver: OYN2Receiver) async -> [OYN1Packet] {
        guard let udp, mediaToken != nil, let stream = streamDescription, stream.supportsUplinkNack else {
            return controls
        }
        let port = stream.udpSourcePort
        let resends = uplinkResends
        uplinkResends.removeAll(keepingCapacity: true)
        for datagram in resends { await udp.send(datagram, toPort: port) }
        var tcp: [OYN1Packet] = []
        for control in controls {
            if let sealed = receiver.sealNack(control.payload), await udp.send(sealed, toPort: port) {
                uplinkResends.append(sealed)
            } else {
                tcp.append(control)
            }
        }
        return tcp
    }

    func setConstrained(_ value: Bool) async {
        guard constrained != value else { return }
        constrained = value
        await applyFrameRateConstraint()
    }

    private func applyFrameRateConstraint() async {
        guard supportsFrameRateControl else { return }
        let fps = constrained ? min(30, policyTargetFPS) : policyTargetFPS
        if (lastSentFPS == nil && Int(streamDescription?.fps ?? 0) == fps) || lastSentFPS == fps {
            return
        }
        lastSentFPS = fps
        do { try await transport.send([.control(3, value: UInt32(fps))]) }
        catch { await close() }
    }

    func setVideoPaused(_ paused: Bool) {
        videoPaused = paused
        if !paused { lastVideo = ProcessInfo.processInfo.systemUptime }
    }

    func selectDisplay(_ id: UInt32) async throws {
        allowsReconfigure = true
        try await transport.send([.control(22, value: id)])
    }

    func setAudio(_ enabled: Bool) async {
        await setAudioOutput(enabled ? .client : .host)
    }

    func setAudioOutput(_ route: AudioOutputRoute) async {
        audioEnabled = route.playsOnClient
        speakerMuteHost = route.mutesHost
        do {
            try await transport.send([
                .control(26, value: speakerMuteHost ? 1 : 0),
                .control(21, value: audioControlValue),
            ])
        } catch {
            await close()
        }
    }

    func setManualBitrateCap(_ kbps: Int) async {
        let clamped = max(1_000, min(100_000, kbps))
        policyTargetBitrateKbps = clamped
        do { try await transport.send([.control(2, value: UInt32(clamped))]) }
        catch { await close() }
    }

    func setManualFrameRate(_ fps: Int) async {
        policyTargetFPS = max(30, min(240, fps))
        await applyFrameRateConstraint()
    }

    func requestManualReconnect(summary: String) async {
        pendingManualReconnect = summary
        await close()
    }

    func close() async {
        closed = true
        await transport.close()
        await udp?.close()
    }
}

private final class EngineInbox: @unchecked Sendable {
    struct Batch {
        let tcp: [(OYN1Packet, Double)]
        let tcpBytes: UInt64
        let udp: [Data]
        let udpDrops: Int
        let tick: Bool
    }

    private struct State {
        var tcp: [(OYN1Packet, Double)] = []
        var tcpBytes: UInt64 = 0
        var udp: [Data] = []
        var udpDrops: Int = 0
        var tick = false
        var wakeScheduled = false
    }

    private let maxUDPDatagrams: Int
    private let wake: @Sendable () -> Void
    private let state = Mutex(State())

    init(maxUDPDatagrams: Int, wake: @escaping @Sendable () -> Void) {
        self.maxUDPDatagrams = maxUDPDatagrams
        self.wake = wake
    }

    func pushTCP(bytes: Int, packets: [OYN1Packet], arrivedAt: Double) {
        let shouldWake = state.withLock { s in
            s.tcpBytes &+= UInt64(max(0, bytes))
            for packet in packets {
                s.tcp.append((packet, arrivedAt))
            }
            if s.wakeScheduled { return false }
            s.wakeScheduled = true
            return true
        }
        if shouldWake { wake() }
    }

    func pushUDP(_ data: Data) {
        let shouldWake = state.withLock { s in
            if s.udp.count >= maxUDPDatagrams {
                s.udp.removeFirst()
                s.udpDrops &+= 1
            }
            s.udp.append(data)
            if s.wakeScheduled { return false }
            s.wakeScheduled = true
            return true
        }
        if shouldWake { wake() }
    }

    func pushTick() {
        let shouldWake = state.withLock { s in
            if s.tick { return false }
            s.tick = true
            if s.wakeScheduled { return false }
            s.wakeScheduled = true
            return true
        }
        if shouldWake { wake() }
    }

    func drainTCP() -> (packets: [(OYN1Packet, Double)], bytes: UInt64) {
        state.withLock { s in
            let packets = s.tcp
            let bytes = s.tcpBytes
            s.tcp.removeAll(keepingCapacity: true)
            s.tcpBytes = 0
            return (packets, bytes)
        }
    }

    func drain() -> Batch? {
        state.withLock { s in
            if s.tcp.isEmpty && s.tcpBytes == 0 && s.udp.isEmpty && !s.tick {
                s.wakeScheduled = false
                return nil
            }
            let batch = Batch(
                tcp: s.tcp,
                tcpBytes: s.tcpBytes,
                udp: s.udp,
                udpDrops: s.udpDrops,
                tick: s.tick
            )
            s.tcp.removeAll(keepingCapacity: true)
            s.tcpBytes = 0
            s.udp.removeAll(keepingCapacity: true)
            s.tick = false
            return batch
        }
    }
}
