import Foundation
import Testing
@testable import OynaStreamCore

struct ThumbnailTests {
    /// A hello-ack for an H.264 480×270 stream over TCP.
    private static func ack() -> OYN1Packet {
        var payload = Data([0, VideoCodec.h264.rawValue])
        payload.appendBE(UInt16(480))
        payload.appendBE(UInt16(270))
        payload.appendBE(UInt16(10))
        payload.appendBE(UInt32(0))
        payload.append(Data(count: 8)) // point size: not reported
        payload.append(0) // TCP
        return OYN1Packet(kind: 2, payload: payload)
    }

    private static func video(keyframe: Bool, bytes: Int = 16) -> OYN1Packet {
        var payload = Data()
        payload.appendBE(UInt64(1_000))
        payload.append(contentsOf: [keyframe ? 1 : 0, 0, 0, 0])
        payload.append(Data(repeating: 0xAB, count: bytes))
        return OYN1Packet(kind: 3, payload: payload)
    }

    @Test func helloAsksForAPreconnectedTcpSession() {
        let hello = ThumbnailWire.hello()
        let bytes = [UInt8](hello.payload)
        #expect(hello.kind == 1)
        #expect(bytes[2] == VideoCodec.h264.rawValue)
        #expect(bytes[3] == ThumbnailWire.preconnectFlag)
        #expect(bytes[3] & 0x02 == 0) // never UDP
    }

    @Test func requestIsControlThirty() {
        #expect(ThumbnailWire.request.kind == 6)
        #expect([UInt8](ThumbnailWire.request.payload) == [30])
    }

    @Test func requestFollowsTheAckThenTheFirstKeyframeIsThePicture() throws {
        var reader = ThumbnailReader()
        guard case .sendRequest = try reader.handle(Self.ack()) else { Issue.record("no request"); return }
        guard case .wait = try reader.handle(OYN1Packet(kind: 12, payload: Data("{}".utf8))) else {
            Issue.record("other packets are skipped"); return
        }
        guard case .wait = try reader.handle(Self.video(keyframe: false)) else { Issue.record("delta kept"); return }
        guard case .done(let picture) = try reader.handle(Self.video(keyframe: true)) else {
            Issue.record("no picture"); return
        }
        #expect(picture.codec == .h264)
        #expect(picture.width == 480 && picture.height == 270)
        #expect(picture.keyframe.data.count == 16)
    }

    @Test func videoBeforeTheAckIsRefused() {
        var reader = ThumbnailReader()
        #expect(throws: WireError.self) { try reader.handle(Self.video(keyframe: true)) }
    }

    @Test func anOversizedKeyframeIsRefused() throws {
        var reader = ThumbnailReader()
        _ = try reader.handle(Self.ack())
        #expect(throws: WireError.self) {
            try reader.handle(Self.video(keyframe: true, bytes: ThumbnailWire.maximumKeyframeBytes + 1))
        }
    }

    @Test func aHostThatNeverAnswersIsCutOff() throws {
        var reader = ThumbnailReader()
        _ = try reader.handle(Self.ack())
        for _ in 1..<ThumbnailWire.maximumPackets {
            _ = try reader.handle(Self.video(keyframe: false))
        }
        #expect(throws: WireError.self) { try reader.handle(Self.video(keyframe: false)) }
    }
}
