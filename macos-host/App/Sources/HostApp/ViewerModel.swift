import AppKit
import OynaHostFfi
import OynaHostKit
import OynaStreamCore
import SwiftUI

/// One discovered computer in the Devices window.
struct ViewerHostChoice: Identifiable, Hashable {
    let id: String
    let name: String
    let host: String
    let port: UInt16
    let role: String
    let security: String

    init(_ discovered: DiscoveredHost) {
        id = "\(discovered.host):\(discovered.port)"
        name = discovered.name
        host = discovered.host
        port = discovered.port
        role = discovered.role
        security = discovered.security
    }
}

/// State for the "Pair" sheet: the code and emblem both screens compare.
struct ViewerPairingPrompt: Identifiable {
    let id = UUID()
    let peerName: String
    let digits: String
    let shapes: [UInt8]
    let colors: [UInt8]
    var typedCode = ""
}

/// The Devices window: discover, pair and connect. One session at a time,
/// because the app is one person watching one screen.
@MainActor
final class ViewerModel: ObservableObject {
    @Published var hosts: [ViewerHostChoice] = []
    @Published var selected: ViewerHostChoice?
    @Published var address = ""
    @Published var pairingCode = ""
    @Published var status = "Looking for computers on your network…"
    @Published var isScanning = false
    @Published var isConnecting = false
    @Published var pairing: ViewerPairingPrompt?
    @Published var pairingStatus = ""
    @Published var connectedHost: String?

    private(set) var session: RemoteSession?
    private var pairingAttempt: ViewerPairing?
    private var window: ViewerWindowController?

    var deviceDirectory: String {
        HostIdentity.defaultDeviceDirectory().path
    }

    func scan() {
        guard !isScanning else { return }
        isScanning = true
        status = "Looking for computers on your network…"
        Task.detached { [weak self] in
            let found = discoverHosts(timeoutMs: 1_400)
            let choices = found.map(ViewerHostChoice.init)
            await MainActor.run {
                guard let self else { return }
                self.hosts = choices
                self.isScanning = false
                self.status = choices.isEmpty
                    ? "No computers found. Make sure Oyna is running on the other computer and both are on the same network."
                    : "\(choices.count) computer\(choices.count == 1 ? "" : "s") found."
                if self.address.isEmpty, let first = choices.first {
                    self.selected = first
                    self.address = first.host
                }
            }
        }
    }

    func pair() {
        let target = resolveAddress()
        guard let target else {
            status = "Pick a computer or type its address first."
            return
        }
        pairingStatus = "Asking \(target.host) to start the comparison…"
        let bridge = PairingEventsBridge()
        bridge.onRequest = { [weak self] peer, digits, shapes, colors in
            Task { @MainActor in
                self?.pairing = ViewerPairingPrompt(
                    peerName: peer,
                    digits: digits,
                    shapes: shapes,
                    colors: colors
                )
                self?.pairingStatus = ""
            }
        }
        bridge.onResult = { [weak self] outcome in
            Task { @MainActor in
                self?.pairingResult(outcome)
            }
        }
        do {
            pairingAttempt = try ViewerPairing.start(
                config: PairingConfig(
                    host: target.host,
                    port: target.port,
                    deviceDir: deviceDirectory,
                    instanceName: "Oyna"
                ),
                events: bridge
            )
        } catch {
            status = "Could not start pairing: \(error.localizedDescription)"
            log("viewer: pairing start failed: \(error)")
        }
    }

    func answerPairing(_ choice: PairingChoice) {
        log("viewer: pairing answer \(choice), attempt=\(pairingAttempt != nil)")
        pairingAttempt?.answer(choice: choice)
        pairingAttempt = nil
        pairing = nil
    }

    private func pairingResult(_ outcome: PairingOutcome) {
        log("viewer: pairing result \(outcome)")
        pairingAttempt = nil
        pairing = nil
        switch outcome {
        case .paired:
            status = "Paired. Press Connect."
            pairingStatus = ""
            log("viewer: paired with a host")
        case .declined:
            status = "The codes did not match. Nothing was paired."
            log("viewer: pairing declined")
        case .failed(let detail):
            status = "Pairing failed: \(detail)"
            log("viewer: pairing failed: \(detail)")
        }
    }

    func connect() {
        guard !isConnecting else { return }
        // One person watches one screen. A second Connect (Return twice, or a
        // double click) must bring the open session forward rather than open a
        // second one the model would immediately forget.
        if session != nil {
            window?.show()
            return
        }
        guard let target = resolveAddress() else {
            status = "Pick a computer or type its address first."
            return
        }
        if selected?.role == "loginwindow" {
            status = "That is the login window. Connect after someone signs in."
            return
        }
        let code = pairingCode.trimmingCharacters(in: .whitespacesAndNewlines)
        let auth: ViewerAuth = code.isEmpty ? .device : .pinned(code: code)
        let config = ViewerConfig(
            host: target.host,
            port: target.port,
            deviceDir: deviceDirectory,
            instanceName: "Oyna",
            auth: auth,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrateKbps: 20_000,
            codec: 2,
            udp: true
        )
        let controller = ViewerWindowController(label: "\(target.host):\(target.port)") { [weak self] in
            self?.session?.close()
            self?.session = nil
            self?.connectedHost = nil
            self?.window = nil
        }
        window = controller
        controller.show()
        let bridge = ViewerEventsBridge(
            renderer: controller.renderer,
            audio: controller.audio,
            model: self,
            window: controller
        )
        isConnecting = true
        status = "Connecting to \(target.host)…"
        Task.detached { [weak self] in
            do {
                let session = try RemoteSession.connect(config: config, events: bridge)
                await MainActor.run {
                    guard let self else { return }
                    self.session = session
                    self.isConnecting = false
                    self.connectedHost = target.host
                    self.status = "Connected to \(target.host)."
                    controller.bind(session: session)
                }
            } catch {
                await MainActor.run {
                    guard let self else { return }
                    self.isConnecting = false
                    self.status = "Could not connect: \(error.localizedDescription)"
                    controller.showFailure(error.localizedDescription)
                    log("viewer: connect failed: \(error)")
                }
            }
        }
    }

    func disconnect() {
        session?.close()
        session = nil
        connectedHost = nil
        window?.closeFromModel()
        window = nil
        status = "Disconnected."
    }

    func sessionEnded() {
        session = nil
        connectedHost = nil
        window = nil
    }

    /// Pick files to send to the connected computer.
    ///
    /// The same path as dropping them on the session window, for people who
    /// would rather use a menu than drag.
    func chooseAndSendFiles() {
        guard let session, let window else { return }
        let panel = NSOpenPanel()
        panel.title = "Send files to \(connectedHost ?? "the remote computer")"
        panel.prompt = "Send"
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.begin { response in
            guard response == .OK, !panel.urls.isEmpty else { return }
            Task { @MainActor in
                window.send(panel.urls, over: session)
            }
        }
    }

    private func resolveAddress() -> (host: String, port: UInt16)? {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let fallback = selected?.port ?? 5901
        if let colon = trimmed.lastIndex(of: ":"), trimmed.firstIndex(of: ":") == colon,
           let port = UInt16(trimmed[trimmed.index(after: colon)...]), port != 0 {
            return (String(trimmed[..<colon]), port)
        }
        return (trimmed, fallback)
    }
}

/// Bridges the Rust callbacks to the main thread. Video goes straight to the
/// renderer's queue; everything else is UI state.
final class ViewerEventsBridge: ViewerEvents, @unchecked Sendable {
    private let renderer: ViewerRenderer
    private let audio: ViewerAudioPlayer
    private weak var model: ViewerModel?
    private weak var window: ViewerWindowController?

    init(
        renderer: ViewerRenderer,
        audio: ViewerAudioPlayer,
        model: ViewerModel,
        window: ViewerWindowController
    ) {
        self.renderer = renderer
        self.audio = audio
        self.model = model
        self.window = window
    }

    func onInfo(info: ViewerStreamInfo) {
        renderer.configure(
            codec: OynaStreamCore.VideoCodec(rawValue: info.codec) ?? .hevc,
            fps: Int(info.fps),
            width: Int(info.width),
            height: Int(info.height)
        )
        Task { @MainActor [weak self] in
            self?.window?.update(info)
        }
    }

    func onVideo(data: Data, ptsUs: UInt64, keyframe: Bool) {
        if ProcessInfo.processInfo.environment["OYNA_VIEWER_DUMP"] != nil {
            dump(data)
        }
        renderer.push(data, ptsUs: ptsUs, keyframe: keyframe)
    }

    /// Rig diagnostic: `OYNA_VIEWER_DUMP=1` writes the Annex-B stream to
    /// /tmp/oyna-viewer.hevc so the decoder can be checked separately.
    private static let dumpLock = NSLock()
    private static var dumped = 0
    private func dump(_ data: Data) {
        Self.dumpLock.lock()
        defer { Self.dumpLock.unlock() }
        guard Self.dumped < 8_000_000 else { return }
        let url = URL(fileURLWithPath: "/tmp/oyna-viewer.hevc")
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        } else {
            FileManager.default.createFile(atPath: url.path, contents: data)
        }
        Self.dumped += data.count
    }

    private var audioPackets: UInt64 = 0

    func onAudio(
        data: Data,
        ptsUs: UInt64,
        sampleRate: UInt32,
        channels: UInt8,
        encoding: UInt8,
        samplesPerFrame: UInt16
    ) {
        audioPackets += 1
        if audioPackets <= 3 || audioPackets.isMultiple(of: 500) {
            log("viewer: onAudio #\(audioPackets) bytes=\(data.count) encoding=\(encoding) rate=\(sampleRate) ch=\(channels)")
        }
        // 1 is PCM: the FFI decoded the host's Opus packet. 2 would be raw
        // Opus, which only reaches a shell that asked for it.
        guard encoding == 1 else { return }
        audio.play(data, sampleRate: sampleRate, channels: channels)
    }

    func onClipboard(text: String) {
        Task { @MainActor in
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        }
    }

    func onNotice(text: String) {
        Task { @MainActor [weak self] in
            self?.window?.setStatus(text)
        }
    }

    func onResume(text: String) {
        Task { @MainActor [weak self] in
            self?.window?.setStatus(text)
        }
    }

    func onClosed(reason: String) {
        audio.stop()
        Task { @MainActor [weak self] in
            self?.window?.showClosed(reason)
            self?.model?.sessionEnded()
        }
    }
}

final class PairingEventsBridge: PairingEvents, @unchecked Sendable {
    var onRequest: ((String, String, [UInt8], [UInt8]) -> Void)?
    var onResult: ((PairingOutcome) -> Void)?

    func onRequest(peerName: String, digits: String, shapes: Data, colors: Data) {
        onRequest?(peerName, digits, [UInt8](shapes), [UInt8](colors))
    }

    func onResult(outcome: PairingOutcome) {
        onResult?(outcome)
    }
}
