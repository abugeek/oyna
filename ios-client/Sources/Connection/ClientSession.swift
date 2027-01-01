import Foundation
import MediaPlayer
import Observation
import OynaStreamCore
import OynaRender
import OSLog
import QuartzCore
import SwiftUI
import UIKit

@MainActor @Observable
final class ClientSession {
    var settings = ConnectionSettings()
    var pairingCode = ""
    var profileName = ""
    private(set) var isConnected = false
    private(set) var isConnecting = false
    /// The session screen stays up from the first picture until the person
    /// ends it, through reconnects (F8).
    private(set) var hasShownPicture = false
    /// The comparison both screens show while adding a device (F2).
    private(set) var pairingPrompt: PairingPrompt?
    /// Goes up by one each time pairing succeeds, so the device's card can
    /// play the Bloom (F2 step 3).
    private(set) var pairedCount = 0
    /// Incremented whenever the stored My Devices / Saved lists change.
    private(set) var deviceRefreshToken = 0
    /// Current friendly device name stored in CoreDevice.
    private(set) var myDeviceName = CoreDevice.shared.deviceName()
    /// Post-pairing mismatch notice when local chose Mine and peer chose less.
    var tierMismatchNotice: String?
    @ObservationIgnored private var pairingAnswer: CheckedContinuation<CorePairingChoice, Never>?
    private(set) var status = String(localized: "Disconnected")
    private(set) var isPaused = false
    private(set) var stream: StreamDescription?
    private(set) var decodedFrames = 0
    private(set) var reconnectCount = 0
    private(set) var features = HostFeatures() {
        didSet {
            if !features.canUseClipboard {
                clipboardFetch = nil
                clipboardText = nil
            }
        }
    }
    /// The host lets this device watch but ignores its input.
    var watchOnly: Bool { features.viewOnly == true }
    private(set) var metrics = StreamMetrics()
    /// How the link feels, graded in Rust so every app agrees (Good, Fair, Poor).
    private(set) var linkGrade: LinkGradeFfi = .good
    @ObservationIgnored private var linkHealth = LinkHealthHandle()
    @ObservationIgnored private var gradedReconnects = 0
    private(set) var clipboardText: String?
    /// Set while a Fetch the person asked for is on its way.
    @ObservationIgnored private var clipboardFetch: Task<Void, Never>? {
        didSet { oldValue?.cancel() }
    }
    var errorMessage: String?
    /// Another device asks to use one of this person's devices; shown as an
    /// alert that names both, answered by `answerApproval`.
    private(set) var approvalAsk: ApprovalAsk?
    @ObservationIgnored private var approvalAnswer: CheckedContinuation<Bool, Never>?
    /// A pairing link from outside the app, waiting for the person's yes.
    var pairingLink: URL?
    /// The latest message of any kind; shown only with the technical details.
    var notice = ""
    /// A message for the person, shown for a few seconds. Set it with `tell`.
    private(set) var message: String?
    @ObservationIgnored private var messageTask: Task<Void, Never>?
    @ObservationIgnored private var audioFailure: String?
    var trackpadMode = false
    /// The file transfer this session runs, if any.
    let files = PhoneFileTransfer()
    /// The host's file limits; `nil` when it takes no files from this device.
    var filesLimits: PhoneFilesLimits?
    /// Files the computer sends to this device.
    let incoming = IncomingFiles()
    @ObservationIgnored private var fileReceiver: PhoneFileReceiver?
    /// The host offers automatic clipboard sync (only to its owner's devices).
    private(set) var clipboardSyncOffered = false
    /// Pictures travel on the clipboard with this host, not only text.
    private(set) var clipboardPicturesOffered = false
    /// Something was copied on this device since the last sync; the session
    /// offers to send it with the system Paste button.
    private(set) var copiedHere = false
    /// True until the first synced text of a session decides which side wins.
    @ObservationIgnored private var syncStartPending = false
    var dragLock = false
    private(set) var cursor = CGPoint(x: 640, y: 360)
    let clock: PlaybackClock
    let presenter: VideoPresenter
    let audio: AudioPlayback
    let library = HostLibrary()
    let discovery = HostDiscovery()
    @ObservationIgnored private var engine: StreamEngine?
    @ObservationIgnored private var connectionTask: Task<Void, Never>?
    @ObservationIgnored private var inputCoalescer = InputCoalescer()
    /// The physical pads connected to this device (Phase 3 plan 05 M2).
    @ObservationIgnored private var controllers: ControllerInput?
    /// The session-wide Desk/Game mode, as the host confirmed it (Phase 3 plan
    /// 02). The viewer applies its settings on the confirmation, not on its own
    /// request, so both ends switch on the same frame boundary.
    private(set) var mode: SessionModeFfi = .desk {
        didSet {
            // The audio playout target follows the mode (plan 12 M2).
            clock.mode = mode
            // And so does the policy intent (plan 02 M2): game mode asks for
            // latency, desk mode goes back to the person's own choice.
            guard mode != oldValue, let engine else { return }
            let next = mode
            Task { [weak self] in
                do { try await engine.setMode(next) }
                catch { self?.logger.debug("policy intent: \(error.localizedDescription)") }
            }
        }
    }
    /// Whether a person pinned the mode, so the automatic sources are ignored.
    private(set) var modePinned = false
    /// The chip that says "Game mode" for three seconds after an automatic
    /// switch, with an Undo that pins Desk.
    private(set) var modeChip: SessionModeFfi?
    /// The shared rule table. Both ends keep one and feed it the same events,
    /// so they cannot disagree about what the mode should be.
    /// What this device's decoders were measured at (Phase 3 plan 08 M6).
    ///
    /// A decoder's advertised frame rate is a capability range, not a
    /// measurement, so the first second of a session is measured and cached per
    /// codec and size.
    @ObservationIgnored private var decodeBudget = DecodeBudgetStore.load()
    /// The measured ceiling for the current stream's codec and size, or `nil`
    /// when it has not been measured.
    ///
    /// Observable so the frame-rate picker drops the rates this decoder cannot
    /// keep up with as soon as the warm-up reports.
    private(set) var decodeCeiling: Int?
    @ObservationIgnored private let modePolicy = ModePolicyHandle()
    @ObservationIgnored private var modeTimer: Timer?
    @ObservationIgnored private var modeChipTask: Task<Void, Never>?
    @ObservationIgnored private var inputTransport: HostTransport?
    @ObservationIgnored private var inputEngine: StreamEngine?
    @ObservationIgnored private var inputAttempt = UUID()
    @ObservationIgnored private var inputDraining = false
    @ObservationIgnored private var generation = UUID()
    @ObservationIgnored private var attemptID = UUID()
    @ObservationIgnored private var pointer: (UInt16, UInt16)?
    @ObservationIgnored private var buttons: UInt8 = 0
    @ObservationIgnored private var keyboard = KeyboardState()
    @ObservationIgnored private var inputGeneration = UUID()
    @ObservationIgnored private var wantsConnection = false
    @ObservationIgnored private var resumeRequested = false
    @ObservationIgnored private var didAutoConnect = false
    @ObservationIgnored private var initialDisplayApplied = false
    /// The host entry let in for "Just this visit"; it must never be saved.
    @ObservationIgnored private var oneTimeVisitID: UUID?
    /// The visit whose person has to say yes each time ("Help someone once").
    @ObservationIgnored private var askOnceID: UUID?
    private var asksOnce: Bool { askOnceID == settings.id }
    /// The person chose Send files on a card: show the picker once it is open.
    var filesAfterOpening = false
    @ObservationIgnored private var lastPairingChoice: CorePairingChoice = .acceptSaved
    @ObservationIgnored private let logger = Logger(subsystem: "oyna.abugeek.mobile", category: "stream")

    init() {
        let clock = PlaybackClock()
        self.clock = clock
        self.presenter = VideoPresenter()
        self.audio = AudioPlayback(clock: clock)
        let overrides = ["--host", "--port", "--legacy", "--pairing-file", "--pairing-document", "--autoconnect"]
        if !overrides.contains(where: ProcessInfo.processInfo.arguments.contains), let host = library.hosts.first {
            settings = host.settings
            profileName = host.name
        }
        // A pairing document imported on this launch, or the long code kept for
        // a host that has not upgraded yet, drives the OPA2 upgrade.
        if let stored = PairingStore.load(id: settings.id) {
            pairingCode = String(data: stored, encoding: .utf8) ?? ""
        }
    }

    private(set) var listeningName: String?
    @ObservationIgnored private var listeningTransport: HostTransport?
    @ObservationIgnored private var stopTarget: Any?

    func listen(to name: String, key: Data) {
        disconnect()
        guard settings.paired, OpusSupport.isAvailable,
              (try? CoreDevice.shared.myDevices().contains { $0.publicKey == key }) == true,
              let link = try? HostTransport(settings: settings) else {
            errorMessage = String(localized: "Audio unavailable.")
            return
        }
        let id = generation
        listeningName = name
        listeningTransport = link
        errorMessage = nil
        audio.enabled = true
        audio.resetCounters()
        clock.reset()
        connectionTask = Task { [weak self] in
            let deadline = Task {
                try await Task.sleep(for: .seconds(12))
                await link.expire()
            }
            defer { deadline.cancel() }
            do {
                try await link.open()
                guard await link.peerKey() == key else { throw ClientError.authentication }
                try Task.checkCancellation()
                try await link.send([OYN1Packet(kind: 51, payload: Data([1]))])
                var framer = OYN1Framer(maximumPayload: 8192)
                var accepted = false
                while !Task.isCancelled {
                    let data = try await link.receive(maximum: 16384)
                    guard let self, self.generation == id else { return }
                    guard !data.isEmpty else { throw ClientError.insecureHost }
                    for packet in try framer.append(data) {
                        guard self.generation == id else { return }
                        if !accepted {
                            guard packet.kind == 51, packet.payload == Data([1]) else { throw ClientError.insecureHost }
                            accepted = true
                            continue
                        }
                        guard packet.kind == 13 else { throw ClientError.insecureHost }
                        let opus = try OpusAudioPacket(payload: packet.payload)
                        guard opus.sampleRate == 48000, opus.channels == 2, opus.samplesPerFrame == 960,
                              opus.ptsMicroseconds < UInt64(Int64.max / 2) else { throw ClientError.insecureHost }
                        for frame in opus.timedFrames {
                            guard self.generation == id else { return }
                            try await self.audio.play(.opus(frame))
                            guard self.generation == id else { return }
                            if self.stopTarget == nil && self.audio.playedBuffers > 0 {
                                deadline.cancel()
                                self.installListeningControls(name)
                            }
                        }
                    }
                }
            } catch {
                guard let self, self.generation == id else { return }
                self.disconnect()
                self.errorMessage = String(localized: "Audio unavailable.")
            }
        }
    }

    private func installListeningControls(_ name: String) {
        MPNowPlayingInfoCenter.default().nowPlayingInfo = [
            MPMediaItemPropertyTitle: name, MPNowPlayingInfoPropertyIsLiveStream: true,
            MPNowPlayingInfoPropertyPlaybackRate: 1.0
        ]
        stopTarget = MPRemoteCommandCenter.shared().stopCommand.addTarget { [weak self] _ in
            Task { @MainActor in if self?.listeningName != nil { self?.disconnect() } }
            return .success
        }
    }

    func connect(tapped: CFTimeInterval? = nil) {
        connect(startup: FirstFrameTrace(start: tapped ?? CACurrentMediaTime(), fromCard: tapped != nil))
    }

    private func connect(startup: FirstFrameTrace) {
        disconnect()
        audio.resetCounters()
        guard settings.isValid else { errorMessage = String(localized: "Enter a valid host, port, and stream size."); return }
        DebugLog.write("connect start host=\(settings.host) port=\(settings.port) paired=\(settings.paired) tls=\(settings.paired)")
        wantsConnection = true
        reconnectCount = 0
        linkHealth = LinkHealthHandle()
        linkGrade = .good
        gradedReconnects = 0
        isConnecting = true
        notice = ""
        dismissMessage()
        audioFailure = nil
        errorMessage = nil
        let id = generation
        // Start the first attempt in the Connect action, before SwiftUI
        // schedules the next layout. Network work runs on the engine actor.
        connectionTask = Task.immediate(priority: .userInitiated) {
            var attempt = settings
            var retries = 0
            var usedFallback = false
            var policyStartMode: PolicyMode?
            var policyEnabled = true
            while !Task.isCancelled && generation == id && wantsConnection {
                attemptID = UUID()
                let sessionAttempt = attemptID
                initialDisplayApplied = false
                do {
                    attempt.audio = settings.audio
                    attempt.audioOutput = settings.audioOutput
                    status = retries > 0 ? String(localized: "Reconnecting…")
                        : asksOnce ? String(localized: "Waiting for \(deviceName) to allow it…") : String(localized: "Connecting…")
                    let arguments = ProcessInfo.processInfo.arguments
                    let automatic = settings.automaticQuality && policyEnabled
                    let policyRequested = automatic || arguments.contains("--policy-shadow")
                    let policyCapabilities = policyRequested ? PolicyCapabilities.current() : nil
                    if automatic, let policyCapabilities,
                       let policy = StreamPolicyBridge(
                           capabilities: policyCapabilities,
                           intent: settings.intent,
                           startMode: policyStartMode,
                           nowMS: UInt64(ProcessInfo.processInfo.systemUptime * 1000)),
                       let mode = policy.mode {
                        settings.width = mode.width
                        settings.height = mode.height
                        settings.fps = mode.fps
                        settings.bitrate = mode.bitrateCapBPS / 1_000
                        settings.quality = mode.cq
                        attempt = settings
                    }
                    let engine = try StreamEngine(settings: attempt,
                                                  legacyCode: pairingCode,
                                                  policyCapabilities: policyCapabilities,
                                                  policyIntent: settings.intent,
                                                  policyActive: automatic,
                                                  policyStartMode: policyStartMode,
                                                  reconnecting: hasShownPicture,
                                                  oneOff: asksOnce)
                    self.engine = engine
                    try await engine.run(callbacks: callbacks(engine: engine, generation: id, attempt: sessionAttempt), startup: startup)
                    throw ClientError.message(String(localized: "The stream ended."))
                } catch let reconnect as ManualReconnect {
                    guard generation == id, !Task.isCancelled else { return }
                    endAttempt()
                    policyStartMode = nil
                    attempt = settings
                    isConnecting = true
                    status = String(localized: "Applying \(reconnect.summary)…")
                    reconnectCount += 1
                    continue
                } catch let reconnect as PolicyReconnect {
                    guard generation == id, !Task.isCancelled else { return }
                    let hostStream = stream
                    endAttempt()
                    if policyStartMode == reconnect.mode {
                        // The host chose a different size, frame rate or codec
                        // and ignored this request once already. Accept the
                        // stream it actually sends instead of reconnecting.
                        if let hostStream {
                            settings.width = Int(hostStream.width)
                            settings.height = Int(hostStream.height)
                            settings.fps = Int(hostStream.fps)
                        }
                        policyEnabled = false
                        policyStartMode = nil
                        notice = String(localized: "The host chose its own stream settings.")
                    } else {
                        settings.width = reconnect.mode.width
                        settings.height = reconnect.mode.height
                        settings.fps = reconnect.mode.fps
                        settings.bitrate = reconnect.mode.bitrateCapBPS / 1_000
                        settings.quality = reconnect.mode.cq
                        policyStartMode = reconnect.mode
                    }
                    attempt = settings
                    isConnecting = true
                    status = String(localized: "Applying \(reconnect.mode.summary)…")
                    reconnectCount += 1
                    continue
                } catch {
                    guard generation == id, !Task.isCancelled else { return }
                    endAttempt()
                    if case WireError.rejected(2) = error, !usedFallback {
                        let fallback: VideoCodec? = switch attempt.codec {
                        case .av1: VideoCodec.hevc
                        case .hevc: VideoCodec.h264
                        case .h264: nil
                        }
                        if let fallback {
                            attempt.codec = fallback
                            usedFallback = true
                            notice = String(localized: "The host uses \(fallback.name).")
                            continue
                        }
                    }
                    let permanent: Bool
                    switch error {
                    // Busy or temporarily unavailable capture can recover after unlock.
                    case WireError.rejected(1), WireError.rejected(3): permanent = false
                    case ClientError.pairing, ClientError.authentication,
                         ClientError.insecureHost, ClientError.notAllowed, WireError.rejected:
                        permanent = true
                    default: permanent = false
                    }
                    logger.error("Stream attempt ended: \(error.localizedDescription)")
                    DebugLog.write("attempt ended: \(error) permanent=\(permanent) retries=\(retries)")
                    saveErrorDiagnostics(error)
                    // Asking again by itself would nag the person there.
                    let asking = asksOnce && !hasShownPicture
                    if permanent || asking || !settings.automaticReconnect || !wantsConnection {
                        disconnect()
                        errorMessage = error.localizedDescription
                        return
                    }
                    isConnecting = true
                    let errLower = error.localizedDescription.lowercased()
                    let portClosed = errLower.contains("refused") || errLower.contains("econnrefused")
                    status = portClosed
                        ? String(localized: "\(deviceName) isn't sharing right now. Turn on sharing there to connect.")
                        : String(localized: "Reconnecting…")
                    notice = error.localizedDescription
                    let delay = RetryPolicy.delay(attempt: retries)
                    retries += 1
                    reconnectCount += 1
                    do { try await Task.sleep(for: delay) }
                    catch { return }
                }
            }
        }
    }

    /// Records what the decoder sustained in its first second (plan 08 M6).
    ///
    /// A decoder's advertised frame rate is a capability range, not a
    /// measurement: a phone that says it does 120 fps at 1080p may do 90 with a
    /// game's bitrate and its own thermal budget. The measurement is cached per
    /// device, so it survives the session and the app.
    private func recordDecodeWarmUp(codec: VideoCodec, width: Int, height: Int, fps: Int) {
        let shared = DecodeBudgetStore.codec(of: codec)
        decodeBudget.record(codec: shared, width: UInt32(width), height: UInt32(height),
                            fpsMax: UInt32(fps))
        DecodeBudgetStore.save(decodeBudget)
        refreshDecodeCeiling()
        logger.info("""
            decode budget: \(codec.name, privacy: .public) \(width)x\(height) \
            measured \(fps) fps, ceiling \(self.decodeCeiling ?? 0)
            """)
    }

    /// Re-reads the measured ceiling for the current stream's codec and size.
    ///
    /// Unmeasured is not a limit: a device we have not measured must not be
    /// blocked from streaming at all, and the first session is how it gets
    /// measured.
    private func refreshDecodeCeiling() {
        guard let stream else {
            decodeCeiling = nil
            return
        }
        decodeCeiling = decodeBudget.ceiling(
            codec: DecodeBudgetStore.codec(of: stream.codec),
            width: UInt32(stream.width),
            height: UInt32(stream.height)
        ).map(Int.init)
    }

    private func callbacks(engine: StreamEngine, generation id: UUID, attempt: UUID) -> StreamCallbacks {
        StreamCallbacks(onStream: { [weak self] stream in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            let firstStream = self.stream == nil
            self.stream = stream
            self.isConnected = true
            self.isConnecting = false
            self.hasShownPicture = true
            self.decodedFrames = 0
            self.notice = ""
            self.refreshDecodeCeiling()
            self.presenter.reset()
            self.presenter.prepareSize(CGSize(width: Int(stream.width), height: Int(stream.height)))
            // Plan 08-M4: ask the panel for the stream's rate. A ProMotion
            // display sits at 60 Hz until something asks.
            self.presenter.setFrameRate(Int(stream.fps))
            self.status = "\(stream.width) × \(stream.height) · \(stream.fps) fps · \(stream.codec.name)"
            self.cursor = CGPoint(x: Double(stream.inputWidth) / 2, y: Double(stream.inputHeight) / 2)
            self.audio.enabled = self.settings.audioOutput.playsOnClient
            UIApplication.shared.isIdleTimerDisabled = true
            self.startInput(transport: engine.transport, engine: engine, attempt: attempt)
            self.updateConstraints()
            // One write per connection. Avoid encoding the host library and
            // refreshing shortcuts three times on the first decode path.
            if firstStream, self.settings.id != self.oneTimeVisitID {
                let hostID = self.settings.id
                let opened = Date()
                Task { @MainActor [weak self] in
                    let key = await engine.transport.peerKey()
                    guard let self, self.generation == id, self.attemptID == attempt,
                          self.settings.id == hostID else { return }
                    do { try self.saveCurrentHost(publicKey: key, usedAt: opened) }
                    catch { self.notice = error.localizedDescription }
                }
            }
            // The code has done its job: the host and this device now hold each
            // other's identities, so later sessions use device TLS.
            if !self.pairingCode.isEmpty {
                self.pairingCode = ""
                if self.settings.id != self.oneTimeVisitID { try? PairingStore.delete(id: self.settings.id) }
            }
        }, onFrame: { [weak self] frame in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            try self.presenter.display(frame)
            if self.notice == NSLocalizedString(StreamCallbacks.recoveringVideo, comment: "") { self.notice = "" }
            if frame.count == 1 || frame.count % 30 == 0 { self.decodedFrames = frame.count }
        }, onFeatures: { [weak self] features in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            let toldWatchOnly = self.watchOnly
            self.features = features
            if self.watchOnly, !toldWatchOnly {
                self.tell(String(localized: "You can watch this screen, but not control it."))
            }
            if !self.initialDisplayApplied, self.settings.displayID != 0,
               features.displays.contains(where: { $0.id == self.settings.displayID }) {
                self.initialDisplayApplied = true
                self.selectDisplay(self.settings.displayID)
            }
        }, onAudio: { [weak self] packet in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            do { try await self.audio.play(packet) }
            catch {
                guard self.generation == id, self.attemptID == attempt else { return }
                self.audio.stop()
                let detail = String(localized: "Audio output unavailable: \(error.localizedDescription)")
                // Every packet fails the same way; say it once.
                guard self.audioFailure != detail else { return }
                self.audioFailure = detail
                self.tell(String(localized: "Sound isn't working on this device right now."))
                self.notice = detail
            }
        }, onMetrics: { [weak self] metrics in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.metrics = metrics
            self.metrics.audioPlayedBuffers = self.audio.playedBuffers
            self.metrics.audioDroppedBuffers = self.audio.droppedBuffers
            self.metrics.audioLostFrames = self.audio.lostFrames
            self.metrics.audioDecodeErrors = self.audio.opusErrors
            self.metrics.audioDropLate = self.audio.droppedLate
            self.metrics.audioDropEarly = self.audio.droppedEarly
            self.metrics.audioDropQueueAhead = self.audio.droppedQueueAhead
            self.metrics.audioSilenceInserts = self.audio.silenceInsertions
            self.metrics.audioTimelineRestarts = self.audio.timelineRestarts
            self.metrics.reconnectCount = self.reconnectCount
            self.gradeLink(metrics)
            self.logAudioSync()
            if ProcessInfo.processInfo.arguments.contains("--diagnostics") {
                do {
                    let data = try JSONEncoder().encode(self.metrics)
                    try data.write(to: URL.documentsDirectory.appending(path: "stream-metrics.json"), options: [.atomic, .completeFileProtectionUnlessOpen])
                } catch { self.logger.error("Could not save diagnostics: \(error.localizedDescription)") }
            }
        }, onClipboard: { [weak self] text in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            guard self.features.canUseClipboard else { return }
            self.clipboardText = text
            // The person asked for it with Fetch, so it goes straight onto
            // this device's clipboard (writing needs no paste prompt).
            if self.clipboardFetch != nil {
                self.clipboardFetch = nil
                UIPasteboard.general.string = text
                self.tell(String(localized: "Copied the computer's clipboard to this device."))
            } else {
                self.notice = String(localized: "Computer clipboard received. Use Copy to put it on this device.")
            }
        }, onNotice: { [weak self] text in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            // The engine sends fixed English phrases; the host's own text has no entry and shows as sent.
            let shown = NSLocalizedString(text, comment: "")
            switch text {
            case StreamCallbacks.recoveringVideo:
                self.notice = shown
                self.presenter.reset()
            case "Trust updated.": self.notice = shown
            default: self.tell(shown)
            }
        }, onRumble: { [weak self] command in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.controllers?.apply(command, nowMilliseconds: Self.monotonicMilliseconds)
        }, onPadAssign: { [weak self] assign in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.controllers?.apply(assign)
        }, onMode: { [weak self] command in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.receiveMode(command)
        }, onWarmUp: { [weak self] codec, width, height, fps in
            Task { @MainActor in
                guard let self, self.generation == id, self.attemptID == attempt else { return }
                self.recordDecodeWarmUp(codec: codec, width: width, height: height, fps: fps)
            }
        }, onFilesLimits: { [weak self] limits in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.filesLimits = limits
            if limits == nil, self.filesAfterOpening {
                self.filesAfterOpening = false
                self.tell(String(localized: "\(self.deviceName) can't take files right now."))
            }
        }, onFilePacket: { [weak self] kind, payload in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.files.receive(kind: kind, payload: payload)
        }, onOffers: { [weak self] clipboardSync, clipboardPictures, sendFiles in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.clipboardPicturesOffered = clipboardPictures
            self.applyOffers(clipboardSync: clipboardSync, sendFiles: sendFiles)
        }, onClipboardSync: { [weak self] text in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.receiveSyncedClipboard(text)
        }, onClipboardPicture: { [weak self] picture, synced in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.receiveClipboardPicture(picture, synced: synced)
        }, onIncomingFilePacket: { [weak self] kind, payload in
            guard let self, self.generation == id, self.attemptID == attempt else { return }
            self.receiveIncomingFiles(kind: kind, payload: payload)
        }, onApprovalRequest: { [weak self] requester, host in
            guard let self, self.generation == id, self.attemptID == attempt else { return false }
            return await self.askApproval(requester: requester, host: host)
        })
    }

    /// Shows who asks for which device and waits for the person's answer.
    private func askApproval(requester: String, host: String) async -> Bool {
        answerApproval(false)
        return await withCheckedContinuation { continuation in
            approvalAnswer = continuation
            approvalAsk = ApprovalAsk(requester: requester, host: host)
        }
    }

    func answerApproval(_ allow: Bool) {
        let continuation = approvalAnswer
        approvalAnswer = nil
        approvalAsk = nil
        continuation?.resume(returning: allow)
    }

    /// The host said what it offers this device. Clipboard sync starts when
    /// the person has it on; receiving files starts when the folder is ready.
    private func applyOffers(clipboardSync: Bool, sendFiles: Bool) {
        clipboardSyncOffered = clipboardSync
        if clipboardSync, ClipboardSyncSetting.isOn {
            syncStartPending = true
            enqueue([.control(31, value: ClipboardPicture.syncOn)])
        }
        if sendFiles, fileReceiver == nil {
            do {
                try FileManager.default.createDirectory(at: IncomingFiles.folder, withIntermediateDirectories: true)
                fileReceiver = try PhoneFileReceiver(directory: IncomingFiles.folder.path)
                enqueue([.control(32, value: 1)])
            } catch {
                logger.error("Folder for received files unavailable: \(error.localizedDescription)")
            }
        }
    }

    /// Turns "Share clipboard with my devices" on or off, for this session too.
    func setClipboardSync(_ on: Bool) {
        ClipboardSyncSetting.isOn = on
        if !on { copiedHere = false }
        guard isConnected, clipboardSyncOffered else { return }
        syncStartPending = on
        enqueue([.control(31, value: on ? ClipboardPicture.syncOn : 0)])
    }

    /// Text the computer copied. Writing the pasteboard needs no prompt.
    ///
    /// The first text of a session is the computer's current clipboard. If
    /// something was copied here since the last sync, that copy is kept and
    /// the session offers to send it instead, so opening Oyna never loses it.
    private func receiveSyncedClipboard(_ text: String) {
        guard ClipboardSyncSetting.isOn else { return }
        clipboardText = text
        if keepsCopyMadeHere() { return }
        let pasteboard = UIPasteboard.general
        pasteboard.string = text
        ClipboardSyncSetting.lastSyncedChangeCount = pasteboard.changeCount
        copiedHere = false
        logger.info("clipboard sync: from computer chars=\(text.count, privacy: .public)")
    }

    /// The start of a session: whether something was copied here since the last
    /// sync, which is then offered to the computer instead of being replaced.
    private func keepsCopyMadeHere() -> Bool {
        guard syncStartPending else { return false }
        syncStartPending = false
        let pasteboard = UIPasteboard.general
        guard let last = ClipboardSyncSetting.lastSyncedChangeCount, last != pasteboard.changeCount,
              pasteboard.hasStrings || (clipboardPicturesOffered && pasteboard.hasImages) else { return false }
        copiedHere = true
        return true
    }

    /// A picture the computer copied, or the answer to Fetch. The same rules as
    /// for text.
    private func receiveClipboardPicture(_ picture: Data, synced: Bool) {
        if synced {
            guard ClipboardSyncSetting.isOn, !keepsCopyMadeHere() else { return }
        } else {
            guard clipboardFetch != nil else { return }
            clipboardFetch = nil
        }
        let pasteboard = UIPasteboard.general
        pasteboard.setData(picture, forPasteboardType: ClipboardPicture.pasteboardType(for: picture))
        clipboardText = nil
        ClipboardSyncSetting.lastSyncedChangeCount = pasteboard.changeCount
        copiedHere = false
        logger.info("clipboard: picture from computer bytes=\(picture.count, privacy: .public)")
        if !synced { tell(String(localized: "Copied the computer's clipboard to this device.")) }
    }

    func dismissCopiedHere() {
        copiedHere = false
        ClipboardSyncSetting.lastSyncedChangeCount = UIPasteboard.general.changeCount
    }

    /// A packet of files the computer is sending to this device.
    private func receiveIncomingFiles(kind: UInt8, payload: Data) {
        guard let fileReceiver else { return }
        let step = fileReceiver.onPacket(kind: kind, payload: payload)
        for frame in step.frames { sendFrame(frame) }
        incoming.apply(step.event)
    }

    /// Stops files the computer is sending, from this side.
    func cancelIncomingFiles() {
        guard let fileReceiver, let frame = fileReceiver.cancel() else { return }
        sendFrame(frame)
        incoming.apply(.cancelled)
    }

    /// Sends the picked files to the connected host.
    func sendFiles(_ urls: [URL]) {
        files.send(urls, limits: filesLimits, transport: inputTransport)
    }

    /// Whether this host takes files from this device.
    var canSendFiles: Bool { isConnected && filesLimits != nil }

    /// A monotonic clock in milliseconds, which is what the shared pad
    /// scheduler takes: it must not jump when the wall clock is adjusted.
    static var monotonicMilliseconds: UInt64 {
        DispatchTime.now().uptimeNanoseconds / 1_000_000
    }

    /// Logs the host PTS audible at the hardware output against the frame the
    /// display timeline says is on screen. Positive means audio is ahead.
    private func logAudioSync() {
        guard let sample = audio.syncSample(),
              let videoPts = presenter.ptsOnScreen(now: CACurrentMediaTime()) else { return }
        let offset = (Double(sample.ptsMicroseconds) - Double(videoPts)) / 1000
        metrics.avOffsetMilliseconds = offset
        metrics.audioPtsUs = sample.ptsMicroseconds
        metrics.videoPtsUs = videoPts
        metrics.audioOutputLatencyMilliseconds = sample.outputLatencySeconds * 1000
        metrics.audioQueuedMilliseconds = sample.queuedMilliseconds
        print("OynaAvSync offset_ms=\(String(format: "%.1f", offset)) "
            + "audio_pts=\(sample.ptsMicroseconds) video_pts=\(videoPts) "
            + "output_latency_ms=\(String(format: "%.1f", sample.outputLatencySeconds * 1000)) "
            + "io_buffer_ms=\(String(format: "%.1f", sample.ioBufferSeconds * 1000)) "
            + "audio_queue_ms=\(String(format: "%.1f", sample.queuedMilliseconds)) "
            + "played=\(audio.playedBuffers) dropped=\(audio.droppedBuffers)")
    }

    private func startInput(transport: HostTransport, engine: StreamEngine, attempt: UUID) {
        inputGeneration = UUID()
        inputCoalescer.removeAll()
        inputTransport = transport
        inputEngine = engine
        inputAttempt = attempt
        inputDraining = false
        startControllers()
        startModeClock()
    }

    // MARK: The on-screen gamepad (plan 06 M3)

    /// The layout the overlay draws, for the current orientation.
    ///
    /// The schema, the defaults and the validation are Rust; this only picks
    /// which one to hand over. A stored layout that this build cannot read falls
    /// back to the default rather than leaving the person with no gamepad.
    private(set) var touchPadLayout: TouchLayoutHandle = .defaultFor(
        orientation: .landscape
    )

    /// Whether the overlay is attached to the session.
    @ObservationIgnored private(set) var touchPadAttached = false

    /// Whether the person is arranging the on-screen gamepad (plan 06 M4).
    private(set) var isEditingTouchPad = false

    /// Whether the on-screen gamepad should be showing.
    ///
    /// The plan's rule: it hides while a real controller is attached and comes
    /// back when it goes, so a person is never fighting two pads for the same
    /// stick.
    var showsTouchPad: Bool {
        TouchPadSetting.isOn && mode == .game && (controllers?.physicalCount ?? 0) == 0
    }

    /// Loads the layout for an orientation, from storage when there is one.
    func loadTouchLayout(portrait: Bool) {
        let layout = TouchPadLayoutStore.load(portrait: portrait)
        // The larger-controls preset is one number on the layout, so a person
        // who needs bigger targets keeps the arrangement they made.
        layout.setScale(percent: UInt16(TouchPadLayoutStore.scale))
        touchPadLayout = layout
    }

    /// Enters or leaves the on-screen gamepad's editor.
    ///
    /// The pad is forced on screen while editing: a person arranging controls
    /// with no controls in front of them has nothing to arrange.
    func setEditingTouchPad(_ on: Bool) {
        guard on != isEditingTouchPad else { return }
        isEditingTouchPad = on
        if on {
            attachTouchPad()
        }
    }

    /// Stores the layout the overlay is drawing, after an edit.
    func saveTouchLayout() {
        TouchPadLayoutStore.save(touchPadLayout)
    }

    /// Puts every control back where the defaults put it.
    func resetTouchLayout() {
        touchPadLayout.reset()
        saveTouchLayout()
    }

    /// Applies the larger-controls preset to the layout on screen.
    ///
    /// The scale is one number on the layout rather than a second layout, so a
    /// person who needs bigger targets keeps the arrangement they made.
    func applyTouchScale() {
        touchPadLayout.setScale(percent: UInt16(TouchPadLayoutStore.scale))
    }

    /// Attaches the on-screen gamepad, if it is not already.
    func attachTouchPad() {
        guard !touchPadAttached, let pads = controllers else { return }
        guard pads.attachTouchPad() != nil else { return }
        touchPadAttached = true
    }

    /// Forgets the on-screen gamepad.
    func detachTouchPad() {
        guard touchPadAttached else { return }
        touchPadAttached = false
        controllers?.detachTouchPad()
    }

    /// Applies one reading from the overlay.
    func updateTouchPad(_ reading: GamepadReading) {
        controllers?.updateTouchPad(reading)
    }

    /// The look area's movement, in relative-mouse mode.
    ///
    /// A relative move, not an absolute one: a mouse-look game reads the delta,
    /// and an absolute position would fight the game's own cursor handling.
    func lookMoved(dx: Float, dy: Float) {
        let stepX = Int16(clamping: Int(dx.rounded()))
        let stepY = Int16(clamping: Int(dy.rounded()))
        guard stepX != 0 || stepY != 0 else { return }
        enqueue([.relative(dx: stepX, dy: stepY, buttons: 0)])
    }

    /// Whether this host offers game mode at all.
    ///
    /// Without the capability the switch is hidden and no `SET_MODE` is sent: a
    /// command nothing would answer is worse than no command.
    var offersGameMode: Bool { features.game != nil }

    /// A person chose Desk or Game. This pins the mode for the session.
    func setMode(_ mode: SessionModeFfi) {
        guard offersGameMode else { return }
        applyMode(mode, source: .manual)
    }

    /// Hands the mode back to the automatic sources.
    func setModeAuto() {
        guard offersGameMode else { return }
        let now = Self.monotonicMilliseconds
        if let confirmed = modePolicy.clearPin(nowMs: now) {
            sendMode(confirmed, source: .auto)
        }
        modePinned = modePolicy.pinned()
    }

    /// Feeds one mode event to the shared table and sends what it decided.
    ///
    /// The table is the rule: a manual choice pins, an automatic source is
    /// ignored while pinned, and leaving game mode waits for both sources to be
    /// gone for ten seconds. Sending only what it returns is what keeps the two
    /// ends from flapping.
    private func applyMode(_ mode: SessionModeFfi, source: ModeSourceFfi) {
        let now = Self.monotonicMilliseconds
        if let confirmed = modePolicy.apply(mode: mode, source: source, nowMs: now) {
            sendMode(confirmed, source: source)
        }
        modePinned = modePolicy.pinned()
        self.mode = modePolicy.mode()
    }

    /// Applies a `SET_MODE` the host sent, which is its confirmation.
    private func receiveMode(_ command: ModeCommand) {
        _ = modePolicy.apply(mode: command.mode, source: command.source, nowMs: Self.monotonicMilliseconds)
        let confirmed = modePolicy.mode()
        let changed = confirmed != mode
        mode = confirmed
        modePinned = modePolicy.pinned()
        if changed, command.source != .manual {
            showModeChip(confirmed)
        }
    }

    private func sendMode(_ mode: SessionModeFfi, source: ModeSourceFfi) {
        enqueue([ModeCommand(mode: mode, source: source).packet])
        logger.info("session mode \(mode == .game ? "game" : "desk") from \(String(describing: source))")
    }

    /// Shows the "Game mode" chip for three seconds.
    private func showModeChip(_ mode: SessionModeFfi) {
        modeChipTask?.cancel()
        modeChip = mode
        modeChipTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            self?.modeChip = nil
        }
    }

    /// Runs the ten-second rule once a second.
    ///
    /// Leaving game mode is the only thing that needs a clock; entering it is
    /// immediate, so a person who picks up a controller sees the switch at once.
    private func startModeClock() {
        modeTimer?.invalidate()
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                let now = Self.monotonicMilliseconds
                if let confirmed = self.modePolicy.tick(nowMs: now) {
                    self.sendMode(confirmed, source: .auto)
                    self.mode = confirmed
                    self.showModeChip(confirmed)
                }
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        modeTimer = timer
    }

    private func stopModeClock() {
        modeTimer?.invalidate()
        modeTimer = nil
        modeChipTask?.cancel()
        modeChipTask = nil
        modeChip = nil
    }

    /// Attaches the pads already connected, and watches for more.
    ///
    /// The first pad is the `ControllerConnected` game-mode source (plan 02
    /// M4): a person who picks up a controller is about to play, so the host
    /// switches to the latency-first settings without being asked. A second pad
    /// changes nothing, so the mode does not flap.
    private func startControllers() {
        controllers?.stop()
        let pads = ControllerInput(
            send: { [weak self] frame in self?.sendFrame(frame) },
            onFirstPad: { [weak self] in
                // The first pad is the `ControllerConnected` source: a person
                // who picks up a controller is about to play.
                self?.applyMode(.game, source: .controllerConnected)
            }
        )
        controllers = pads
        pads.start()
    }

    private func stopControllers() {
        controllers?.stop()
        controllers = nil
    }

    /// Sends one already-encoded frame, such as a pad snapshot from the shared
    /// scheduler, through the same queue as every other input packet.
    private func sendFrame(_ frame: Data) {
        var framer = OYN1Framer()
        guard let packets = try? framer.append(frame) else { return }
        enqueue(packets)
    }

    private func endAttempt() {
        isPaused = false
        files.connectionEnded()
        // The receiver removes partial files; nothing more can reach the host.
        _ = fileReceiver?.cancel()
        fileReceiver = nil
        incoming.connectionEnded()
        clipboardSyncOffered = false
        clipboardPicturesOffered = false
        copiedHere = false
        syncStartPending = false
        filesLimits = nil
        releaseInput()
        stopControllers()
        stopModeClock()
        inputTransport = nil
        inputEngine = nil
        inputCoalescer.removeAll()
        inputGeneration = UUID()
        inputDraining = false
        let oldEngine = engine
        engine = nil
        if let oldEngine { Task { @concurrent in await oldEngine.close() } }
        isConnected = false
        stream = nil
        features = HostFeatures()
        audio.stop()
        presenter.reset()
        UIApplication.shared.isIdleTimerDisabled = false
    }

    /// Opens the selected device for one visit: the person there is asked, only
    /// watching is asked for, and nothing about it is saved.
    func visitOnce() {
        settings.paired = true
        pairingCode = ""
        oneTimeVisitID = settings.id
        askOnceID = settings.id
        connect()
    }

    /// Pairs this phone with the host that just opened an offer. The host and
    /// this screen show the same code and emblem; the person confirms both.
    func pair() {
        disconnect()
        guard settings.isValid else {
            errorMessage = String(localized: "Enter a valid host and port first.")
            return
        }
        // Pairing is device TLS regardless of a stale saved-host flag, so an
        // old Compatibility host can be upgraded from here.
        settings.paired = true
        isConnecting = true
        status = String(localized: "Pairing…")
        errorMessage = nil
        let isScanMode = pairingCode.contains("/p#") || pairingCode.hasPrefix("oyna://p#")
        tierMismatchNotice = nil
        connectionTask = Task {
            lastPairingChoice = .acceptSaved
            do {
                let transport = try HostTransport(settings: settings)
                defer { Task { await transport.close() } }
                let outcome: HostTransport.PairingOutcome
                if isScanMode {
                    outcome = try await transport.pairScan(qrUrl: pairingCode)
                } else {
                    outcome = try await transport.pair { [weak self] shown in
                        await self?.askPairing(shown) ?? .reject
                    }
                }
                guard let resolvedTier = outcome.resolvedTier else {
                    isConnecting = false
                    status = String(localized: "Disconnected")
                    return
                }
                if outcome.downgradedFromMine {
                    tierMismatchNotice = String(localized: "Saved. The other person did not add it to My Devices.")
                }
                if isScanMode {
                    // The link's secret has done its job. Left in place it
                    // reads as an old long code, and the connect below tried
                    // the legacy upgrade with it and failed.
                    pairingCode = ""
                    if let name = outcome.peerName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
                        profileName = name
                    }
                }
                oneTimeVisitID = resolvedTier == .once ? settings.id : nil
                try? saveCurrentHost(publicKey: outcome.peerKey)
                isConnecting = false
                status = String(localized: "Paired")
                pairedCount += 1
                deviceRefreshToken += 1
                connect()
            } catch {
                // Cancelled: disconnect() already reset the state, and a newer
                // attempt may own it by now.
                guard !Task.isCancelled else { return }
                isConnecting = false
                status = String(localized: "Disconnected")
                if isScanMode {
                    // The code rotates every 30 s and works once; a stale one
                    // must not linger as a "long code" for the next connect.
                    pairingCode = ""
                    errorMessage = String(localized: "Couldn't add it with the QR code. On the other device, choose Add a device again and scan the new code.")
                } else {
                    errorMessage = String(localized: "Couldn't add it. Make sure Oyna is open on the other device, then try again.")
                }
            }
        }
    }

    /// Handles an incoming oyna:// deep link, e.g. from a camera scan of a QR code (Phase 2 N8).
    /// The device's name for messages: the saved name, else the address.
    private var activityName: String {
        library.hosts.first(where: { $0.id == settings.id })?.name ?? settings.host
    }

    /// Handles an incoming oyna:// deep link, e.g. from a camera scan of a QR code (Phase 2 N8).
    ///
    /// `scanned` is true only for a code this app's own scanner just read: that
    /// scan is the person's answer. Any app or web page can open the same link,
    /// so a pairing link from outside waits in `pairingLink` for a yes.
    func handleOpenUrl(_ url: URL, scanned: Bool = false) {
        if let id = SharedDevices.deviceToOpen(from: url) {
            DeviceOpenRequests.shared.pendingID = id
            return
        }
        let raw = url.absoluteString
        if ScanAddress.isScanLink(raw) {
            do {
                let parsed = try parseScanPayload(url: raw)
                guard let target = parsed.addresses.lazy.compactMap({
                    ScanAddress.split($0, defaultPort: ConnectionSettings.defaultPort)
                }).first else {
                    errorMessage = String(localized: "This QR code has no address to connect to. Show the code again on the other device and scan it.")
                    return
                }
                guard scanned else {
                    pairingLink = url
                    return
                }
                // A new device starts from fresh settings. Writing the scanned
                // address into the settings on screen gave it the id (and the
                // Bonjour name) of whichever device was selected, so saving
                // the new one replaced that saved device.
                newHost()
                settings.host = target.host
                settings.port = target.port
                pairingCode = raw
                pair()
            } catch {
                errorMessage = String(localized: "This QR code isn't an Oyna pairing code. Show the code again on the other device and scan it.")
            }
        }
    }

    private func askPairing(_ shown: CoreConfirmation) async -> CorePairingChoice {
        if let peerName = shown.peerName, !peerName.isEmpty {
            profileName = peerName
        }
        if ProcessInfo.processInfo.arguments.contains("--accept-pairing") {
            lastPairingChoice = .acceptMine
            return .acceptMine
        }
        let myDevicesCount = (try? CoreDevice.shared.myDevices().count) ?? 0
        let softCap = CoreDevice.shared.myDevicesSoftCap
        let prompt = PairingPrompt(peerName: profileName.isEmpty ? settings.host : profileName,
                                   digits: shown.groupedDigits,
                                   shapes: shown.shapes,
                                   colors: shown.colors,
                                   myDevicesCount: myDevicesCount,
                                   myDevicesSoftCap: softCap)
        let timeout = Task { @MainActor in
            do { try await Task.sleep(for: .seconds(120)) } catch { return }
            if self.pairingPrompt?.id == prompt.id { self.answerPairing(.reject) }
        }
        defer { timeout.cancel() }
        return await withCheckedContinuation { continuation in
            pairingAnswer = continuation
            pairingPrompt = prompt
        }
    }

    /// The person's answer from the pairing sheet. Safe to call twice.
    func answerPairing(_ choice: CorePairingChoice) {
        lastPairingChoice = choice
        let continuation = pairingAnswer
        pairingAnswer = nil
        pairingPrompt = nil
        continuation?.resume(returning: choice)
    }

    func disconnect() {
        if let listeningTransport {
            Task { await listeningTransport.close() }
            self.listeningTransport = nil
            listeningName = nil
            if let stopTarget {
                MPRemoteCommandCenter.shared().stopCommand.removeTarget(stopTarget)
                self.stopTarget = nil
                MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
            }
        }
        answerApproval(false)
        hasShownPicture = false
        filesAfterOpening = false
        wantsConnection = false
        resumeRequested = false
        releaseInput()
        stopControllers()
        stopModeClock()
        let oldEngine = engine
        inputTransport = nil
        inputEngine = nil
        inputCoalescer.removeAll()
        inputGeneration = UUID()
        inputDraining = false
        generation = UUID()
        attemptID = UUID()
        connectionTask?.cancel()
        connectionTask = nil
        engine = nil
        if let oldEngine {
            Task { @concurrent in await oldEngine.close() }
            Task { @concurrent in
                do { try await Task.sleep(for: .milliseconds(250)); await oldEngine.close() }
                catch { return }
            }
        }
        isConnected = false
        isConnecting = false
        stream = nil
        features = HostFeatures()
        decodedFrames = 0
        status = String(localized: "Disconnected")
        audio.stop()
        presenter.reset()
        UIApplication.shared.isIdleTimerDisabled = false
    }

    func suspend() {
        if listeningName != nil && audio.playedBuffers > 0 {
            discovery.stop()
            return
        }
        let shouldResume = wantsConnection && settings.automaticReconnect
        disconnect()
        resumeRequested = shouldResume
        discovery.stop()
    }

    func resume() {
        discovery.start()
        if resumeRequested { connect() }
    }

    func autoConnect() {
        discovery.start()
        guard !didAutoConnect else { return }
        didAutoConnect = true
        #if DEBUG
        let args = ProcessInfo.processInfo.arguments
        if args.contains("--diagnostics"), args.contains("--host"),
           let i = args.firstIndex(of: "--startup-trials"), i + 1 < args.count,
           let trials = Int(args[i + 1]), (1...50).contains(trials) {
            Task { await runStartupTrials(trials, pinned: args.contains("--startup-pin")) }
            return
        }
        #endif
        if ProcessInfo.processInfo.arguments.contains("--pair-device") { pair() }
        else if ProcessInfo.processInfo.arguments.contains("--autoconnect") { connect() }
    }

    #if DEBUG
    // Exercise the normal Connect action and session view. A dedicated rig
    // credential lives in memory for this batch only, never in the library.
    private func runStartupTrials(_ count: Int, pinned: Bool) async {
        let code: String
        if pinned {
            let file = URL.documentsDirectory.appending(path: "oyna-startup.key")
            do {
                code = try String(contentsOf: file, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
                try FileManager.default.removeItem(at: file)
                guard PairingCode.key(from: code) != nil else { throw ClientError.authentication }
            } catch {
                DebugLog.write("startup rig: credential unavailable")
                return
            }
        } else {
            code = ""
        }
        let target = settings.id
        oneTimeVisitID = target
        let reconnect = settings.automaticReconnect
        defer {
            if pairingCode == code { pairingCode = "" }
            if settings.id == target { settings.automaticReconnect = reconnect }
        }
        settings.automaticReconnect = false
        DebugLog.write("startup rig: begin trials=\(count)")
        for trial in 1...count {
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled, settings.id == target, !wantsConnection,
                  UIApplication.shared.applicationState == .active else { break }
            pairingCode = code
            DebugLog.write("startup rig: attempt=\(trial)")
            let trace = FirstFrameTrace(fromCard: false)
            connect(startup: trace)
            let attempt = generation
            let deadline = CACurrentMediaTime() + 10
            while !Task.isCancelled && trace.pending && generation == attempt &&
                  wantsConnection && CACurrentMediaTime() < deadline {
                try? await Task.sleep(for: .milliseconds(25))
            }
            guard generation == attempt else { break }
            disconnect()
            pairingCode = ""
            if trace.pending {
                DebugLog.write("startup rig: no presentation")
                break
            }
        }
        DebugLog.write("startup rig: end")
    }
    #endif

    func setDeviceName(_ name: String) throws {
        try CoreDevice.shared.setDeviceName(name)
        myDeviceName = CoreDevice.shared.deviceName()
    }

    func refreshDeviceState() {
        myDeviceName = CoreDevice.shared.deviceName()
        deviceRefreshToken += 1
    }

    /// Keeps the current host in the list, unless this is a one-time visit.
    func saveCurrentHost(publicKey: Data? = nil, usedAt: Date? = nil) throws {
        guard settings.id != oneTimeVisitID else { return }
        let existingKey = library.hosts.first(where: { $0.id == settings.id })?.publicKey
        try library.save(SavedHost(
            id: settings.id,
            name: profileName.isEmpty ? settings.host : profileName,
            settings: settings,
            publicKey: publicKey ?? existingKey,
            lastUsed: usedAt
        ))
    }

    func selectHost(_ host: SavedHost) {
        disconnect()
        settings = host.settings
        profileName = host.name
        pairingCode = ""
    }

    func newHost() {
        disconnect()
        settings = ConnectionSettings(arguments: [])
        profileName = ""
        pairingCode = ""
        errorMessage = nil
    }

    func selectDiscovered(_ host: DiscoveredHost) {
        disconnect()
        settings = ConnectionSettings(arguments: [])
        settings.host = host.name
        settings.serviceName = host.serviceName
        settings.serviceDomain = host.domain
        // A discovered host is reached with device TLS; if this device is not
        // paired yet the TLS/pairing flow says so. There is no compatibility
        // transport to select any more (plan 13 SEC1), and plan 14 removed the
        // TXT key that used to hint at one.
        profileName = host.name
        pairingCode = ""
    }

    /// Opens a screen another device just asked to show here, after a yes. It
    /// isn't kept: the address is only where that device is right now.
    func openShown(host: String, port: UInt16, name: String) {
        newHost()
        settings.host = host
        settings.port = Int(port)
        profileName = name
        oneTimeVisitID = settings.id
        connect()
    }

    func forgetHost(_ host: SavedHost) {
        do {
            if settings.id == host.id { disconnect() }
            try library.remove(host.id)
        } catch { errorMessage = error.localizedDescription }
    }

    /// True once everything is erased; the app then only asks to be reopened.
    private(set) var isForgotten = false

    func forgetEverything() throws {
        disconnect()
        discovery.stop()
        try StoredData.erase()
        isForgotten = true
    }

    /// Gives a paired device a name only this one shows; empty goes back to its own.
    func rename(_ key: Data, to name: String) throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        try CoreDevice.shared.setDeviceNickname(key, nickname: trimmed.isEmpty ? nil : trimmed)
        refreshDeviceState()
    }

    /// Removes a paired device everywhere this one keeps it. One of My Devices
    /// is removed from all of them.
    func removeDevice(_ device: TrustedDevice) async throws {
        let key = device.publicKey
        if listeningName != nil { disconnect() }
        if device.kind == .personal {
            _ = try await Task.detached { try CoreDevice.shared.revoke(key) }.value
        } else {
            try CoreDevice.shared.removeSavedDevice(key)
        }
        for host in library.hosts where host.publicKey == key { forgetHost(host) }
        refreshDeviceState()
    }

    func updateConstraints() {
        let lowPower = settings.respectLowPowerMode && ProcessInfo.processInfo.isLowPowerModeEnabled
        let constrained = lowPower || ProcessInfo.processInfo.thermalState == .serious || ProcessInfo.processInfo.thermalState == .critical
        let engine = engine
        Task { @concurrent in await engine?.setConstrained(constrained) }
    }

    func selectDisplay(_ id: UInt32) {
        releaseInput()
        initialDisplayApplied = true
        settings.displayID = id
        let engine = engine
        Task {
            do { try await engine?.selectDisplay(id) }
            catch { notice = error.localizedDescription }
        }
    }

    private func persistSettingsIfSaved() {
        guard let existing = library.hosts.first(where: { $0.id == settings.id }) else { return }
        let name = profileName.isEmpty ? settings.host : profileName
        try? library.save(SavedHost(id: settings.id, name: name, settings: settings, publicKey: existing.publicKey))
    }

    func applyAutomaticProfile(_ intent: StreamIntent) {
        settings.automaticQuality = true
        settings.intent = intent
        persistSettingsIfSaved()
        let engine = engine
        Task { await engine?.requestManualReconnect(summary: "\(String(localized: "Auto")) · \(intent.name)") }
    }

    func applyLiveResolution(width: Int, height: Int) {
        settings.automaticQuality = false
        settings.width = width
        settings.height = height
        if width >= 2560, settings.bitrate < 20_000 {
            settings.bitrate = 20_000
        }
        settings.quality = 84
        persistSettingsIfSaved()
        let engine = engine
        Task { await engine?.requestManualReconnect(summary: "\(height)p") }
    }

    func applyLiveFrameRate(_ fps: Int) {
        settings.automaticQuality = false
        settings.fps = fps
        persistSettingsIfSaved()
        let engine = engine
        Task { await engine?.setManualFrameRate(fps) }
    }

    func applyLiveBitrateCap(_ kbps: Int) {
        settings.bitrate = kbps
        persistSettingsIfSaved()
        let engine = engine
        Task { await engine?.setManualBitrateCap(kbps) }
    }

    func setAudio(_ enabled: Bool) {
        setAudioOutput(enabled ? .client : .host)
    }

    func setAudioOutput(_ route: AudioOutputRoute) {
        settings.audioOutput = route
        settings.audio = route.playsOnClient
        audio.enabled = route.playsOnClient
        if !route.playsOnClient { audio.stop() }
        persistSettingsIfSaved()
        let engine = engine
        Task { @concurrent in await engine?.setAudioOutput(route) }
    }

    /// What the Paste button handed over: text, or a picture when there is no
    /// text.
    func pasteToHost(_ items: [PastedItem]) {
        switch items.first {
        case .text(let text): pasteToHost([text])
        case .picture(let picture): pastePictureToHost(picture)
        case nil: return
        }
    }

    private func pastePictureToHost(_ picture: Data) {
        guard isConnected, features.canUseClipboard else { return }
        guard clipboardPicturesOffered else {
            tell(String(localized: "This computer takes only text from the clipboard."))
            return
        }
        let copied = UIPasteboard.general.changeCount
        Task { [weak self] in
            // Off the main actor: a photo is made again, which takes a moment.
            let file = await Task.detached { ClipboardPicture.fileToSend(picture) }.value
            guard let self, self.isConnected, self.features.canUseClipboard, self.clipboardPicturesOffered else { return }
            guard let file else {
                self.tell(String(localized: "Couldn't send this picture."))
                return
            }
            self.enqueue([.clipboardPicture(file)])
            self.tell(String(localized: "Clipboard sent to host."))
            if self.clipboardSyncOffered {
                self.copiedHere = false
                ClipboardSyncSetting.lastSyncedChangeCount = copied
            }
        }
    }

    func pasteToHost(_ strings: [String]) {
        guard isConnected, features.canUseClipboard, let text = strings.first, text.utf8.count <= 65_536 else { return }
        enqueue([.clipboard(text)])
        tell(String(localized: "Clipboard sent to host."))
        if clipboardSyncOffered {
            copiedHere = false
            ClipboardSyncSetting.lastSyncedChangeCount = UIPasteboard.general.changeCount
        }
    }

    /// Asks the computer for its clipboard; the answer is copied onto this
    /// device as soon as it arrives.
    func fetchClipboard() {
        guard isConnected, features.canUseClipboard else { return }
        clipboardFetch = Task { [weak self] in
            // A picture may be 4 MB, so leave time for a slow link.
            do { try await Task.sleep(for: .seconds(30)) } catch { return }
            guard let self, !Task.isCancelled else { return }
            self.clipboardFetch = nil
            self.tell(String(localized: "No clipboard text received."))
        }
        enqueue([.control(23, value: ClipboardPicture.taken)])
    }
    func copyClipboard() { if let clipboardText { UIPasteboard.general.string = clipboardText; tell(String(localized: "Copied host clipboard.")) } }

    /// Shows a message under the bar for six seconds, and reads it to VoiceOver.
    private func tell(_ text: String) {
        notice = text
        message = text
        UIAccessibility.post(notification: .announcement, argument: text)
        messageTask?.cancel()
        messageTask = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(6)) } catch { return }
            self?.message = nil
        }
    }

    func dismissMessage() {
        messageTask?.cancel()
        message = nil
    }

    /// Maps a point in the remote view to the host's advertised input space.
    ///
    /// The visible rect is derived from the encoded video size, but a 720p
    /// stream of a 4K desktop still expects coordinates in the host's full
    /// point (or full video-pixel) space.
    func remotePoint(_ location: CGPoint, in bounds: CGSize, clamp: Bool = false) -> (UInt16, UInt16)? {
        guard let stream else { return nil }
        return VideoGeometry.remotePoint(location, in: bounds,
            width: stream.width, height: stream.height,
            inputWidth: stream.inputWidth, inputHeight: stream.inputHeight, clamp: clamp)
    }

    func drawMark(_ kind: UInt8, at location: CGPoint, in bounds: CGSize) {
        guard !watchOnly, !isPaused, let stream else { return }
        if kind == 35 { enqueue([.control(35, value: 0)]); return }
        guard let point = remotePoint(location, in: bounds) else { return }
        let x = UInt32(point.0) * 65535 / max(1, UInt32(stream.inputWidth))
        let y = UInt32(point.1) * 65535 / max(1, UInt32(stream.inputHeight))
        enqueue([.control(kind, value: x << 16 | y)])
    }

    func pointerChanged(location: CGPoint, start: CGPoint, bounds: CGSize) {
        if buttons == 0 {
            guard let point = remotePoint(start, in: bounds) else { return }
            pointer = point
            buttons = 1
            enqueue([.mouse(x: point.0, y: point.1, buttons: 1, action: 1)])
        }
        guard let point = remotePoint(location, in: bounds, clamp: true) else { return }
        pointer = point
        cursor = CGPoint(x: Int(point.0), y: Int(point.1))
        enqueue([.mouse(x: point.0, y: point.1, buttons: buttons, action: 0)])
    }

    func pointerEnded() {
        guard let pointer, buttons != 0 else { return }
        buttons = 0
        enqueue([.mouse(x: pointer.0, y: pointer.1, buttons: 0, action: 2)])
    }

    func click(button: UInt8 = 1, point: CGPoint? = nil) {
        guard let stream else { return }
        pointerEnded()
        let point = point ?? cursor
        let x = UInt16(min(Double(stream.inputWidth - 1), max(0, point.x)))
        let y = UInt16(min(Double(stream.inputHeight - 1), max(0, point.y)))
        cursor = CGPoint(x: Int(x), y: Int(y))
        pointer = (x, y)
        enqueue([.mouse(x: x, y: y, buttons: button, action: 1), .mouse(x: x, y: y, buttons: 0, action: 2)])
    }

    func trackpadMove(_ delta: CGSize, bounds: CGSize) {
        guard let stream else { return }
        let scale = max(Double(stream.inputWidth) / max(1, bounds.width),
                        Double(stream.inputHeight) / max(1, bounds.height))
        let x = UInt16(min(Double(stream.inputWidth - 1), max(0, cursor.x + delta.width * scale)))
        let y = UInt16(min(Double(stream.inputHeight - 1), max(0, cursor.y + delta.height * scale)))
        if dragLock && buttons == 0 { enqueue([.mouse(x: x, y: y, buttons: 1, action: 1)]); buttons = 1 }
        cursor = CGPoint(x: Int(x), y: Int(y)); pointer = (x, y)
        enqueue([.mouse(x: x, y: y, buttons: buttons, action: 0)])
    }

    func scroll(_ delta: CGSize) {
        guard let stream else { return }
        let point = pointer ?? (stream.inputWidth / 2, stream.inputHeight / 2)
        enqueue([.mouse(x: point.0, y: point.1, buttons: 0, action: 3,
            scrollX: Int16(clamping: Int(delta.width)), scrollY: Int16(clamping: Int(delta.height)))])
    }

    func sendText(_ text: String, modifiers: [UInt32] = []) { sendKeys(KeySym.text(text), modifiers: modifiers) }

    func sendKeys(_ keys: [UInt32], modifiers: [UInt32] = []) {
        var packets = modifiers.map { OYN1Packet.key(down: true, keysym: $0) }
        for key in keys { packets += [.key(down: true, keysym: key), .key(down: false, keysym: key)] }
        packets += modifiers.reversed().map { .key(down: false, keysym: $0) }
        enqueue(packets)
    }

    func hardwareKey(_ keysym: UInt32, identity: String, down: Bool, modifiers: Set<UInt32>) {
        guard isConnected else { return }
        enqueue(keyboard.event(identity: identity, keysym: keysym, down: down, modifiers: modifiers))
    }

    func releaseInput() {
        pointerEnded()
        dragLock = false
        enqueue(keyboard.releaseAll())
    }

    /// Sets or toggles host streaming pause state (Phase 2 D5).
    func setPaused(_ paused: Bool) {
        guard isConnected, let engine else { return }
        isPaused = paused
        Task { await engine.setVideoPaused(paused) }
        enqueue([.pause(paused)])
        logger.info("session pause toggled: \(paused)")
    }

    func togglePause() {
        setPaused(!isPaused)
    }

    /// Switches video delivery to TLS TCP fallback (Phase 2 D7).
    func triggerTcpFallback() {
        enqueue([.fallbackTcp()])
        tell(String(localized: "Using a slower connection."))
        logger.info("switched session to TCP fallback")
    }

    // MARK: Mouse, trackpad and Apple Pencil on iPad

    /// A mouse or trackpad pointer resting over the picture: the remote
    /// pointer follows it with no button held, so hover menus and tooltips
    /// work as on a computer.
    func pointerHover(location: CGPoint, bounds: CGSize) {
        guard buttons == 0, !trackpadMode,
              let point = remotePoint(location, in: bounds) else { return }
        pointer = point
        cursor = CGPoint(x: Int(point.0), y: Int(point.1))
        enqueue([.mouse(x: point.0, y: point.1, buttons: 0, action: 0)])
    }

    /// A mouse or trackpad button went down: pressed at once, like a real
    /// mouse, with no tap-or-drag guess. `button` uses the wire bits
    /// (1 left, 2 right, 4 middle).
    func pointerPressed(_ button: UInt8, location: CGPoint, bounds: CGSize) {
        guard let point = remotePoint(location, in: bounds) else { return }
        if buttons != 0 { pointerEnded() }
        pointer = point
        cursor = CGPoint(x: Int(point.0), y: Int(point.1))
        buttons = button
        enqueue([.mouse(x: point.0, y: point.1, buttons: button, action: 1)])
    }

    /// The pointer moved with a button held.
    func pointerDragged(location: CGPoint, bounds: CGSize) {
        guard buttons != 0, let point = remotePoint(location, in: bounds, clamp: true) else { return }
        pointer = point
        cursor = CGPoint(x: Int(point.0), y: Int(point.1))
        enqueue([.mouse(x: point.0, y: point.1, buttons: buttons, action: 0)])
    }

    /// Apple Pencil on the picture, sent as a pen: a Windows PC gets real pen
    /// input with pressure and tilt; other hosts treat it as the pointer.
    /// `action` is the wire value (0 down, 1 move, 2 up, 3 hover).
    func pencil(location: CGPoint, bounds: CGSize, action: UInt8,
                pressure: Double = 0.5, tilt: (Double, Double) = (0, 0)) {
        guard let point = remotePoint(location, in: bounds, clamp: true) else { return }
        cursor = CGPoint(x: Int(point.0), y: Int(point.1))
        let level = UInt16(min(1024, max(0, (pressure * 1024).rounded())))
        let tiltX = Int8(clamping: Int(tilt.0.rounded()))
        let tiltY = Int8(clamping: Int(tilt.1.rounded()))
        enqueue([.pen(x: point.0, y: point.1, pressure: action == 2 || action == 3 ? 0 : level,
                      tiltX: tiltX, tiltY: tiltY, action: action)])
    }

    private func saveErrorDiagnostics(_ error: Error) {
        guard ProcessInfo.processInfo.arguments.contains("--diagnostics") else { return }
        // Replacing or closing the app cancels its task; that is not a
        // connection failure and must not overwrite the last real error.
        if error is CancellationError { return }
        let text = "\(Date().ISO8601Format())\n\(error.localizedDescription)\n\(String(describing: error))\n"
        do {
            try text.write(to: URL.documentsDirectory.appending(path: "stream-error.txt"),
                           atomically: true, encoding: .utf8)
        } catch {
            logger.error("Could not save error diagnostics: \(error.localizedDescription)")
        }
    }

    private func enqueue(_ packets: [OYN1Packet]) {
        guard isConnected, !packets.isEmpty else { return }
        let before = inputCoalescer.droppedPackets
        inputCoalescer.append(contentsOf: packets)
        if inputCoalescer.droppedPackets > before {
            logger.warning("input queue overflow; dropped \(self.inputCoalescer.droppedPackets) packets")
        }
        pumpInput()
    }

    /// Sends queued input without letting a stalled TCP write serialize every
    /// pointer move behind it. Redundant moves were already coalesced; control
    /// and button transitions remain in order.
    private func pumpInput() {
        guard !inputDraining, let transport = inputTransport else { return }
        inputDraining = true
        let inputID = inputGeneration
        let attempt = inputAttempt
        let engine = inputEngine
        Task {
            defer {
                if inputGeneration == inputID { inputDraining = false }
            }
            do {
                while inputGeneration == inputID {
                    let batch = inputCoalescer.takeBatch()
                    if batch.isEmpty { break }
                    try await transport.send(batch)
                }
            } catch {
                guard inputGeneration == inputID, attemptID == attempt else { return }
                notice = String(localized: "Input connection ended. Reconnecting…")
                await engine?.close()
            }
        }
    }
}

/// What the pairing sheet shows: the same code and emblems as the other screen.
struct PairingPrompt: Identifiable, Equatable {
    let id = UUID()
    let peerName: String
    let digits: String
    let shapes: [UInt8]
    let colors: [UInt8]
    let myDevicesCount: Int
    let myDevicesSoftCap: Int
}

extension ClientSession {
    /// The device's name for the session control and cards (§3: never an address).
    var deviceName: String {
        if !profileName.isEmpty { return profileName }
        return settings.serviceName ?? settings.host
    }

    /// Plain words for the stream state: no codec, fps or bitrate.
    var qualityWord: LocalizedStringKey {
        if isConnecting && hasShownPicture { return "Reconnecting…" }
        if isConnecting { return "Connecting…" }
        switch linkGrade {
        case .good: return "Sharp"
        case .fair: return "Fair connection"
        case .poor: return "Slow connection"
        }
    }

    var qualityColor: Color {
        if isConnecting { return .orange }
        switch linkGrade {
        case .good: return .green
        case .fair: return .yellow
        case .poor: return .red
        }
    }

    /// Feeds one second of numbers to the shared grader. A reconnect starts the
    /// grade fresh but keeps the "slow" hint to once a session.
    func gradeLink(_ metrics: StreamMetrics) {
        if metrics.reconnectCount != gradedReconnects {
            gradedReconnects = metrics.reconnectCount
            linkHealth.resetAfterReconnect()
        }
        let sample = LinkSampleFfi(
            rttMs: metrics.rttMilliseconds,
            shownFps: metrics.presentedFPS,
            missedFps: metrics.missedFPS,
            unansweredPingMs: metrics.unansweredPingMilliseconds
        )
        linkGrade = linkHealth.sample(sample: sample)
        if linkHealth.takeSlowHint(), message == nil {
            tell(String(localized: "The connection is slow. A closer Wi-Fi or a lower quality in Settings can help."))
        }
    }
}

/// A one-off access request, as the person sees it.
struct ApprovalAsk: Identifiable, Equatable {
    let id = UUID()
    let requester: String
    let host: String
}
