import AppKit
import OynaHostFfi
import OynaRender
import OynaStreamCore
import QuartzCore
import XCTest

/// Opt-in viewer for a live, pinned, view-only rig. The host can be another
/// device or a local process. Use a fresh identity, never the user's Keychain.
final class LiveStartupTests: XCTestCase {
    @MainActor
    func testLiveFirstPresentation() async throws {
        let env = ProcessInfo.processInfo.environment
        try XCTSkipUnless(env["OYNA_LIVE_VIEWER"] == "1")
        guard env["OYNA_FILE_KEYSTORE"] == "1" else { return XCTFail("Set OYNA_FILE_KEYSTORE=1") }
        let keyFile = try XCTUnwrap(env["OYNA_RIG_KEY_FILE"])
        let code = try String(contentsOfFile: keyFile, encoding: .utf8)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard PairingCode.key(from: code) != nil else { return XCTFail("Invalid rig pin") }
        let scratch = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: scratch) }
        let config = ViewerConfig(
            host: env["OYNA_RIG_HOST"] ?? "127.0.0.1",
            port: try XCTUnwrap(UInt16(env["OYNA_RIG_PORT"] ?? "5901")),
            deviceDir: scratch.path, instanceName: "Startup test", auth: .pinned(code: code),
            width: 1280, height: 720, fps: 30, bitrateKbps: 20_000, codec: 1, udp: false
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
        for trial in 1...20 {
            print("startup rig: attempt=\(trial)")
            let trace = FirstFrameTrace(fromCard: false)
            let layer = CAMetalLayer()
            layer.frame = view.bounds
            view.layer?.addSublayer(layer)
            defer { layer.removeFromSuperlayer() }
            let sink = try LiveFrames(layer: layer, trace: trace)
            let session = try await Task.detached {
                trace.mark(.open)
                return try RemoteSession.connect(config: config, events: sink)
            }.value
            defer { session.close() }
            let deadline = CACurrentMediaTime() + 8
            while trace.pending && CACurrentMediaTime() < deadline {
                try await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertFalse(trace.pending, "No Metal presentation in trial \(trial)")
            if trace.pending { break }
        }
    }
}

private final class LiveFrames: ViewerEvents, @unchecked Sendable {
    private let renderer: OynaRenderer
    private let trace: FirstFrameTrace
    private let queue = DispatchQueue(label: "oyna.live.viewer", qos: .userInteractive)

    init(layer: CAMetalLayer, trace: FirstFrameTrace) throws {
        self.trace = trace
        renderer = try OynaRenderer()
        renderer.attach(to: layer)
    }

    func onInfo(info: ViewerStreamInfo) {
        trace.mark(.stream)
        queue.async { [self] in
            renderer.configure(codec: .h264, width: Int(info.width), height: Int(info.height))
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
