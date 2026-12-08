import Foundation
import XCTest
@testable import OynaHostKit

/// Runs the macOS host's `StreamServer` inside the test runner when
/// `OYNA_MAC_RIG_HOST=1` is set so multi-platform LAN hardware E2E runs can
/// test real macOS OYN2 UDP media under Xcode's Local Network permissions.
final class MockRigHostTests: XCTestCase {
    func testRunMockStreamRig() throws {
        let env = ProcessInfo.processInfo.environment
        guard env["OYNA_MAC_RIG_HOST"] == "1" else {
            throw XCTSkip("set OYNA_MAC_RIG_HOST=1 to run the mock rig host")
        }
        var options = HostOptions()
        options.port = UInt16(env["OYNA_RIG_PORT"] ?? "5912") ?? 5912
        options.fps = Int(env["OYNA_RIG_FPS"] ?? "60") ?? 60
        options.bitrateKbps = Int(env["OYNA_RIG_BITRATE"] ?? "12000") ?? 12000
        options.audioRedundancy = Int(env["OYNA_RIG_AUDIO_REDUNDANCY"] ?? "2") ?? 2
        options.pairingKeyFile = env["OYNA_RIG_KEY_FILE"] ?? "/tmp/rig-mac-5912.key"
        options.mockStream = env["OYNA_RIG_CLIP"] ?? "/tmp/rig-mac-clip.h264"
        options.logInput = true
        let duration = TimeInterval(env["OYNA_RIG_DURATION"] ?? "20") ?? 20

        let server = StreamServer(options: options)
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                try server.run()
            } catch {
                fputs("mock rig host failed: \(error)\n", stderr)
            }
        }
        Thread.sleep(forTimeInterval: duration)
    }
}
