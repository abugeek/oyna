import AppKit
import OynaHostFfi
import OynaRender
import OynaStreamCore
import QuartzCore
import XCTest

/// Opt-in viewer for a live, view-only TLS rig. The host can be another
/// device or a local process. Use only isolated file-backed rig identities.
final class LiveStartupTests: XCTestCase {
    @MainActor
    func testLiveFirstPresentation() async throws {
        let env = ProcessInfo.processInfo.environment
        try XCTSkipUnless(env["OYNA_LIVE_VIEWER"] == "1")
        guard env["OYNA_FILE_KEYSTORE"] == "1" else { return XCTFail("Set OYNA_FILE_KEYSTORE=1") }
        let hoverMS = try XCTUnwrap(Int(env["OYNA_RIG_WARMUP_MS"] ?? "0"))
        guard (0...2500).contains(hoverMS) else { return XCTFail("Invalid standby interval") }
        let intervalMS = try XCTUnwrap(Int(env["OYNA_RIG_INTERVAL_MS"] ?? "0"))
        guard (0...10000).contains(intervalMS) else { return XCTFail("Invalid interval between trials") }
        let scratch = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: scratch) }
        let identity = scratch.appendingPathComponent("viewer")
        let auth: ViewerAuth
        if let directory = env["OYNA_RIG_DEVICE_DIR"] {
            guard env["OYNA_RIG_KEY_FILE"] == nil else { return XCTFail("Choose one rig identity") }
            // The test can receive trust updates. Keep the source rig unchanged.
            try FileManager.default.copyItem(at: URL(fileURLWithPath: directory), to: identity)
            auth = .device
        } else {
            let keyFile = try XCTUnwrap(env["OYNA_RIG_KEY_FILE"])
            let code = try String(contentsOfFile: keyFile, encoding: .utf8)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            guard PairingCode.key(from: code) != nil else { return XCTFail("Invalid rig pin") }
            auth = .pinned(code: code)
        }
        // Match ViewerModel.viewerConfig for a desktop card, or retain the
        // common 720p H.264 configuration used by the phone comparisons.
        let desktop = env["OYNA_RIG_DESKTOP"] == "1"
        let config = ViewerConfig(
            host: env["OYNA_RIG_HOST"] ?? "127.0.0.1",
            port: try XCTUnwrap(UInt16(env["OYNA_RIG_PORT"] ?? "5901")),
            deviceDir: identity.path, instanceName: "Startup test", auth: auth,
            width: desktop ? 2560 : 1280, height: desktop ? 1440 : 720,
            fps: desktop ? 60 : 30, bitrateKbps: 20_000, codec: desktop ? 2 : 1, udp: desktop
        )
        let app = NSApplication.shared
        let oldPolicy = app.activationPolicy()
        app.setActivationPolicy(.accessory)
        defer { app.setActivationPolicy(oldPolicy) }
        MetalPresenter.prepareDefaultPipeline()
        let panel = NSPanel(contentRect: NSRect(x: 20, y: 20, width: 320, height: 200),
                            styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        panel.ignoresMouseEvents = true
        panel.level = .floating
        panel.orderFrontRegardless()
        defer { panel.close() }
        let view = try XCTUnwrap(panel.contentView)
        view.wantsLayer = true
        var completed = 0
        for trial in 1...20 {
            // Delay only after the previous session has closed. Keep the default
            // back-to-back case to catch hosts that are still releasing a slot.
            if trial > 1 && intervalMS > 0 {
                try await Task.sleep(for: .milliseconds(intervalMS))
            }
            let standby = hoverMS == 0 ? nil : Task.detached(priority: .userInitiated) {
                try preConnectHost(config: config)
            }
            defer { if standby != nil { cancelPreConnect() } }
            if standby != nil { try await Task.sleep(for: .milliseconds(hoverMS)) }
            print("startup rig: attempt=\(trial) warmup_ms=\(hoverMS)")
            let trace = FirstFrameTrace(fromCard: false)
            let layer = CAMetalLayer()
            layer.frame = view.bounds
            view.layer?.addSublayer(layer)
            defer { layer.removeFromSuperlayer() }
            let sink = try LiveFrames(layer: layer, trace: trace, config: config)
            let session = try await Task.detached {
                trace.mark(.open)
                return try RemoteSession.connect(config: config, events: sink)
            }.value
            defer { session.close() }
            let deadline = CACurrentMediaTime() + 8
            while trace.pending && CACurrentMediaTime() < deadline {
                try await Task.sleep(for: .milliseconds(10))
            }
            if let standby {
                let prepared = (try? await standby.value) ?? false
                if prepared { completed += 1 }
                print("startup rig: standby_completed=\(prepared)")
            }
            XCTAssertFalse(trace.pending, "No Metal presentation in trial \(trial)")
            if trace.pending { break }
        }
        if hoverMS > 0 {
            XCTAssertGreaterThan(completed, 0, "No standby completed. Check AC power and rig availability.")
        }
    }
}

private final class LiveFrames: ViewerEvents, @unchecked Sendable {
    private let renderer: OynaRenderer
    private let trace: FirstFrameTrace
    private let config: ViewerConfig
    private let queue = DispatchQueue(label: "oyna.live.viewer", qos: .userInteractive)

    init(layer: CAMetalLayer, trace: FirstFrameTrace, config: ViewerConfig) throws {
        self.trace = trace
        self.config = config
        renderer = try OynaRenderer()
        renderer.attach(to: layer)
    }

    func onInfo(info: ViewerStreamInfo) {
        trace.mark(.stream)
        XCTAssertTrue(info.encrypted)
        XCTAssertEqual(info.udp, config.udp)
        XCTAssertEqual(info.codec, config.codec)
        guard let codec = OynaStreamCore.VideoCodec(rawValue: info.codec) else {
            return XCTFail("Unknown codec")
        }
        queue.async { [self] in
            renderer.configure(codec: codec, width: Int(info.width), height: Int(info.height))
        }
    }

    func onVideo(data: Data, ptsUs: UInt64, keyframe: Bool) {
        trace.mark(.video)
        queue.async { [self] in
            guard trace.pending else { return }
            renderer.push(VideoAccessUnit(ptsMicroseconds: ptsUs, isKeyframe: keyframe, data: data),
                          startup: trace, report: { print($0) })
        }
    }

    func onAudio(data: Data, ptsUs: UInt64, sampleRate: UInt32, channels: UInt8,
                 encoding: UInt8, samplesPerFrame: UInt16) {}
    func onClipboard(text: String) {}
    func onClipboardPicture() {}
    func onNotice(text: String) {}
    func onResume(text: String) {}
    func onClosed(reason: String) {}
}
