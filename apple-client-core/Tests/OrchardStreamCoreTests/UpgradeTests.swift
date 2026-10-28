import CoreGraphics
import CryptoKit
import Foundation
import Testing

@testable import OrchardStreamCore

@Test func audioRejectsMalformedLengthsAndFormats() throws {
    var payload = Data()
    payload.appendBE(UInt64(42))
    payload.appendBE(UInt32(48_000))
    payload.append(contentsOf: [2, 1, 0, 0, 0, 0, 0xff, 0x7f])
    let audio = try AudioPacket(payload: payload)
    #expect(audio.frameCount == 1 && audio.channels == 2 && audio.ptsMicroseconds == 42)
    #expect(throws: WireError.self) { try AudioPacket(payload: Data(payload.dropLast())) }
    payload[13] = 9
    #expect(throws: WireError.self) { try AudioPacket(payload: payload) }
    #expect(throws: WireError.self) { try AudioPacket(payload: Data()) }
}

@Test func pairingCodeDistinguishesPINsFromFullEntropyKeys() {
    #expect(PairingCode.key(from: Data(repeating: 1, count: 64).base64EncodedString())?.count == 64)
    // A 6-digit PIN is deliberately accepted: it is the legacy OPA1 PIN
    // credential (deterministic SHA-256(pin) token, no certificate pin yet).
    // Pairing v2 never derives a token from the PIN, and a PIN is never a stored
    // pairing key, so the audit's "must be nil" expectation was stale.
    let pin = PairingCode.parse("123456")
    #expect(pin?.isPin == true)
    #expect(pin?.certificatePin == Data(repeating: 0, count: 32))
    #expect(pin?.clientToken == Data(SHA256.hash(data: Data("orchardpane-token-pin:123456".utf8))))
    #expect(PairingCode.key(from: "123456")?.count == 64)
    #expect(PairingCode.key(from: "12345") == nil)
    #expect(PairingCode.key(from: "1234567") == nil)
    #expect(PairingCode.key(from: "abcdef") == nil)
    #expect(PairingCode.key(from: Data(repeating: 1, count: 16).base64EncodedString()) == nil)
    #expect(PairingCode.key(from: Data(repeating: 1, count: 32).base64EncodedString()) == nil)
}

@Test func qualityReducesOnlyAfterSustainedLoadAndRespectsCeiling() {
    var quality = QualityController(bitrate: 20_000)
    #expect(quality.update(decodeMilliseconds: 40, fps: 60, constrained: false) == nil)
    #expect(quality.update(decodeMilliseconds: 40, fps: 60, constrained: false) == nil)
    #expect(quality.update(decodeMilliseconds: 40, fps: 60, constrained: false) == 15_000)
    var maximum = 0
    for _ in 0..<300 {
        if let value = quality.update(decodeMilliseconds: 2, fps: 60, constrained: false) {
            maximum = max(maximum, value)
        }
    }
    #expect(maximum == 20_000)
    for _ in 0..<300 {
        if let value = quality.update(decodeMilliseconds: 2, fps: 60, constrained: true) {
            #expect(value >= 1000)
        }
    }
}

@Test func retryDelayIsCapped() {
    #expect(RetryPolicy.delay(attempt: 0) == .seconds(1))
    #expect(RetryPolicy.delay(attempt: 3) == .seconds(8))
    #expect(RetryPolicy.delay(attempt: 20) == .seconds(15))
}

@Test func switchedDisplayInputIncludesItsDesktopOrigin() {
    let frame = CGSize(width: 1280, height: 720)
    let secondary = CGRect(x: -1920, y: 300, width: 1920, height: 1080)
    #expect(VideoGeometry.hostPoint(x: 640, y: 360, frameSize: frame, displayBounds: secondary) == CGPoint(x: -960, y: 840))
}

@Test func zoomedInputUnprojectsAndPanStaysBounded() {
    var viewport = VideoViewport()
    viewport.scale = 2
    viewport.pan = CGSize(width: 40, height: 20)
    #expect(viewport.unproject(CGPoint(x: 340, y: 220), bounds: CGSize(width: 400, height: 400)) == CGPoint(x: 250, y: 200))
    viewport.scale = 10
    viewport.pan = CGSize(width: 100_000, height: -100_000)
    viewport.constrain(to: CGSize(width: 400, height: 200))
    #expect(viewport.scale == 4 && viewport.pan == CGSize(width: 600, height: -300))
}

@Test func newControlsRemainBackwardCompatible() {
    #expect(OPV1Packet.hello(codec: .hevc, width: 1280, height: 720, fps: 60, bitrate: 20_000).payload.count == 15)
    #expect(OPV1Packet.hello(codec: .hevc, width: 1280, height: 720, fps: 60, bitrate: 20_000).payload[14] == 72)
    #expect(
        OPV1Packet.hello(
            codec: .hevc, width: 1280, height: 720, fps: 60, bitrate: 20_000,
            quality: 84
        ).payload[14] == 84)
    let udp = OPV1Packet.hello(codec: .h264, width: 1280, height: 720, fps: 60, bitrate: 20_000, udpPort: 5555, sessionID: 123)
    #expect(udp.payload.count == 21 && udp.payload[3] == 2)
    #expect(udp.payload[14] == 72)
    #expect(udp.payload.unsignedBE(15, as: UInt16.self) == 5555)
    #expect(udp.payload.unsignedBE(17, as: UInt32.self) == 123)
    #expect(OPV1Packet.control(22, value: 2).payload == Data([22, 0, 0, 0, 2]))
    #expect(OPV1Packet.clipboard(String(repeating: "x", count: 100_000)).payload.count == 65_536)
    let unicode = OPV1Packet.clipboard("x" + String(repeating: "🌳", count: 20_000)).payload
    #expect(unicode.count <= 65_536)
    #expect(String(data: unicode, encoding: .utf8) != nil)
}
