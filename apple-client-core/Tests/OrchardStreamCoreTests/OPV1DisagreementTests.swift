import Foundation
import XCTest

@testable import OrchardStreamCore

// One test per implementation disagreement in `docs/design/opv1-wire.md`
// section 7, using the shared corpus wherever the vector is the contract.
final class OPV1DisagreementTests: XCTestCase {
    func testD02NonZeroReservedBytesAreIgnoredAndPreserved() throws {
        let vector = try OPV1VectorCorpus.named("header_reserved_nonzero")
        let frame = try OPV1Frame.decode(vector.bytes)
        XCTAssertEqual(frame.header.reserved, 0xbeef)
        XCTAssertEqual(try frame.encoded(), vector.bytes)
        // Senders write zero: a frame built by this module does not set it.
        let fresh = try OPV1Frame(type: .ping, payload: Data([1]))
        XCTAssertEqual(Array(fresh.header.encoded[6..<8]), [0, 0])
    }

    func testD03UnknownPacketTypeIsFramedAndOnlyStrictParsingRejectsIt() throws {
        let vector = try OPV1VectorCorpus.named("unknown_type_17")
        var framer = OPV1Framer()
        let packets = try framer.append(vector.bytes)
        XCTAssertEqual(packets.count, 1)
        XCTAssertEqual(packets.first?.type, PacketType.unknown(17))
        XCTAssertEqual(packets.first?.type.name, "unknown")
        XCTAssertEqual(packets.first?.payload, Data([0xaa, 0xbb, 0xcc]))
        XCTAssertThrowsError(try PacketType(strict: 17)) { error in
            XCTAssertEqual((error as? OPV1Error)?.code, "unknown_type")
        }
    }

    func testD04PayloadAboveSixteenMiBIsRejectedBeforeTheBody() throws {
        let oversized = OPV1Header(
            kind: PacketType.video.wireID,
            payloadLength: UInt32(OPV1Header.maximumPayload + 1)
        ).encoded
        XCTAssertEqual(oversized.count, OPV1Header.size)
        XCTAssertThrowsError(try OPV1Frame.decode(oversized)) { error in
            XCTAssertEqual((error as? OPV1Error)?.code, "length_exceeds_max")
        }
        // The maximum itself is a valid declared length; only the body is missing.
        XCTAssertThrowsError(try OPV1VectorCorpus.frame(named: "exact_max_truncated")) { error in
            XCTAssertEqual((error as? OPV1Error)?.code, "truncated")
        }
    }

    func testD05HelloPayloadCapIsHostPolicyNotFraming() throws {
        // The corpus vector is 4097 bytes: framing-valid, above the Mac host's
        // 4096-byte application cap (`maximumHelloPayload`).
        let frame = try OPV1VectorCorpus.frame(named: "hello_payload_4097")
        XCTAssertEqual(frame.header.type, .hello)
        XCTAssertEqual(Int(frame.header.payloadLength), 4_097)
        XCTAssertEqual(frame.payload.count, 4_097)
    }

    func testD06HelloCodecMaskIsReadAtBothOffsets() throws {
        let tcp = try OPV1VectorCorpus.frame(named: "hello_codec_mask_tcp")
        let tcpHello = try XCTUnwrap(HelloRequest.parse(tcp.payload))
        XCTAssertEqual(tcpHello.codecMask, 0x06)
        XCTAssertEqual(tcpHello.preferredCodec(hostMask: 0x06), VideoCodec.av1.rawValue)
        XCTAssertEqual(tcpHello.preferredCodec(hostMask: 0x02), VideoCodec.hevc.rawValue)
        XCTAssertNil(tcpHello.preferredCodec(hostMask: 0x01))

        // The corpus entry carries the mask at offset 21 but left payload flag
        // bit 1 clear, so the spec-correct UDP form is derived from it here.
        // (Reported as a Rust generator defect: the framing bytes are unchanged.)
        var udpPayload = try OPV1VectorCorpus.frame(named: "hello_codec_mask_udp").payload
        udpPayload[udpPayload.startIndex + 3] |= 0x02
        let udpHello = try XCTUnwrap(HelloRequest.parse(udpPayload))
        XCTAssertEqual(udpHello.codecMask, 0x05)
        XCTAssertEqual(udpHello.udpPort, 42_000)
        XCTAssertEqual(udpHello.udpSession, 0x1234_5678)
        XCTAssertEqual(udpHello.preferredCodec(hostMask: 0x07), VideoCodec.av1.rawValue)
        XCTAssertNil(udpHello.preferredCodec(hostMask: 0x02))

        let legacy = try OPV1VectorCorpus.frame(named: "hello_legacy_14")
        XCTAssertNil(try XCTUnwrap(HelloRequest.parse(legacy.payload)).codecMask)
    }

    func testD07HelloAckRequiresTwentyOneBytesAndAcceptsLegacyAndNonce() throws {
        XCTAssertThrowsError(try StreamDescription(ack: OPV1VectorCorpus.frame(named: "hello_ack_9").payload))
        for name in ["hello_ack_21", "hello_ack_24", "helloAck_25", "helloAck_41_with_nonce"] {
            let payload = try OPV1VectorCorpus.frame(named: name).payload
            XCTAssertNoThrow(try StreamDescription(ack: payload), name)
        }
        let legacy = try StreamDescription(ack: OPV1VectorCorpus.frame(named: "hello_ack_24").payload)
        XCTAssertEqual(legacy.udpSourcePort, 42_000)
        XCTAssertFalse(legacy.supportsUplinkNack)
        let current = try StreamDescription(ack: OPV1VectorCorpus.frame(named: "helloAck_25").payload)
        XCTAssertTrue(current.supportsUplinkNack)
        let nonce = try StreamDescription(ack: OPV1VectorCorpus.frame(named: "helloAck_41_with_nonce").payload)
        XCTAssertTrue(nonce.supportsUplinkNack)
    }

    func testD08UnknownMouseActionIsIgnoredNotFatal() throws {
        let frame = try OPV1VectorCorpus.frame(named: "mouse_unknown_action")
        let unknown = try XCTUnwrap(MouseEvent.parse(frame.payload))
        XCTAssertNil(unknown.action)
        XCTAssertEqual(unknown.actionRaw, 7)
        // The packet still parses, so a host can drop it without closing.
        XCTAssertEqual(unknown.x, 10)
        XCTAssertEqual(unknown.y, 20)

        let known = try XCTUnwrap(
            MouseEvent.parse(try OPV1VectorCorpus.frame(named: "mouse_absolute_down").payload))
        XCTAssertEqual(known.action, .down)
    }

    func testD09UnknownControlCommandIsIgnoredNotFatal() throws {
        let frame = try OPV1VectorCorpus.frame(named: "control_unknown_command")
        let unknown = try XCTUnwrap(ControlEvent.parse(frame.payload))
        XCTAssertNil(unknown.command)
        XCTAssertEqual(unknown.commandRaw, 99)
        XCTAssertEqual(unknown.value, 42)

        let known = try XCTUnwrap(
            ControlEvent.parse(try OPV1VectorCorpus.frame(named: "control_request_keyframe").payload))
        XCTAssertEqual(known.command, .requestKeyframe)
    }

    func testD10NackRequiresExactlyHeaderPlusIndices() throws {
        let valid = try XCTUnwrap(
            NackEvent.parse(try OPV1VectorCorpus.frame(named: "nack").payload))
        XCTAssertEqual(valid.frameID, 7)
        XCTAssertEqual(valid.fecGroupID, 2)
        XCTAssertEqual(valid.indices, [0, 2, 5])

        let trailing = try OPV1VectorCorpus.frame(named: "nack_trailing_byte")
        XCTAssertNil(NackEvent.parse(trailing.payload))
    }

    func testD11GamepadTypeIsFramedAndParsed() throws {
        let vector = try OPV1VectorCorpus.named("gamepad")
        let frame = try OPV1Frame.decode(vector.bytes)
        XCTAssertEqual(frame.header.type, .gamepad)
        XCTAssertEqual(frame.header.type.wireID, 16)
        let event = try XCTUnwrap(GamepadEvent.parse(frame.payload))
        XCTAssertEqual(event.controllerID, 1)
        XCTAssertEqual(event.buttons, 0x8001)
        XCTAssertEqual(event.leftTrigger, 128)
        XCTAssertEqual(event.rightTrigger, 255)
        XCTAssertEqual(event.leftX, -12_345)
        XCTAssertEqual(event.rightX, 32_000)
        // A host without gamepads still frames it; the app switch ignores it.
        var framer = OPV1Framer()
        XCTAssertEqual(try framer.append(vector.bytes).first?.type, .gamepad)
    }

    func testD12PingAcceptsZeroToEightBytesAndPadsMissingTimestamp() throws {
        let empty = try OPV1VectorCorpus.frame(named: "ping_empty")
        XCTAssertEqual(PingEvent.parse(empty.payload).clientSendMicroseconds, 0)
        XCTAssertEqual(PingEvent.parse(Data([1, 2])).clientSendMicroseconds, 0)
        let full = try OPV1VectorCorpus.frame(named: "ping_full")
        XCTAssertEqual(PingEvent.parse(full.payload).clientSendMicroseconds, 0x0123_4567_89ab_cdef)
        // The host always answers with a full 24-byte pong, even for an empty ping.
        let pong = PongPayload(
            clientSendMicroseconds: 0, hostReceiveMicroseconds: 1, hostSendMicroseconds: 2)
        XCTAssertEqual(pong.encoded.count, 24)
        XCTAssertEqual(PongEvent(payload: pong.encoded)?.clientSendMicroseconds, 0)
    }

    func testD13ShortPongIsIgnoredNotFatal() throws {
        let short = try OPV1VectorCorpus.frame(named: "pong_short")
        XCTAssertEqual(short.payload.count, 8)
        XCTAssertNil(PongEvent(payload: short.payload))
        let full = try XCTUnwrap(
            PongEvent(payload: try OPV1VectorCorpus.frame(named: "pong_full").payload))
        XCTAssertEqual(full.clientSendMicroseconds, 1)
        XCTAssertEqual(full.hostReceiveMicroseconds, 2)
        XCTAssertEqual(full.hostSendMicroseconds, 3)
    }

    func testD14EmptyPcmAudioIsDroppedWithoutClosing() throws {
        let empty = try OPV1VectorCorpus.frame(named: "audio_empty_pcm")
        XCTAssertEqual(empty.header.type, .audio)
        XCTAssertTrue(ReceivedAudio.decode(payload: empty.payload).isEmpty)
        XCTAssertThrowsError(try ReceivedAudio.parse(payload: empty.payload))

        let pcm = try OPV1VectorCorpus.frame(named: "audio_pcm")
        let decoded = ReceivedAudio.decode(payload: pcm.payload)
        XCTAssertEqual(decoded.count, 1)
        guard let first = decoded.first, case .pcm(let packet) = first else {
            return XCTFail("expected PCM audio")
        }
        XCTAssertEqual(packet.ptsMicroseconds, 1_000_000)
        XCTAssertEqual(packet.frameCount, 2)
    }

    func testD15NoticeIsCappedAtTwoThousandAndFortyEightOnAScalarBoundary() throws {
        let oversized = try OPV1VectorCorpus.frame(named: "notice_2049")
        XCTAssertNil(OPV1Notice.text(from: oversized.payload))

        let split = String(repeating: "a", count: 2_047) + "\u{1F642}"
        let truncated = OPV1Notice.payload(split)
        XCTAssertLessThanOrEqual(truncated.count, OPV1Notice.maximumBytes)
        XCTAssertEqual(truncated.count, 2_047)
        XCTAssertNotNil(String(data: truncated, encoding: .utf8))

        let splitEarlier = String(repeating: "a", count: 2_046) + "\u{1F642}"
        XCTAssertEqual(OPV1Notice.payload(splitEarlier).count, 2_046)
        XCTAssertEqual(OPV1Notice.text(from: OPV1Notice.payload("hello")), "hello")
    }

    func testD16SequenceIsAdvisoryAndPreservedOnReEncode() throws {
        let vector = try OPV1VectorCorpus.named("sequence_u32_max")
        let frame = try OPV1Frame.decode(vector.bytes)
        XCTAssertEqual(frame.header.sequence, UInt32.max)
        XCTAssertEqual(try frame.encoded(), vector.bytes)
        // New senders default to zero.
        let fresh = try OPV1Frame(type: .ping, payload: Data([1]))
        XCTAssertEqual(Array(fresh.header.encoded[8..<12]), [0, 0, 0, 0])
    }

    func testD17TrailingBytesAreNotPartOfTheFrameAndExactModeRejectsThem() throws {
        let vector = try OPV1VectorCorpus.named("trailing_byte_after_packet")
        let frame = try OPV1Frame.decode(vector.bytes)
        XCTAssertEqual(frame.payload.count, 13)
        XCTAssertLessThan(frame.consumed, vector.bytes.count)
        XCTAssertEqual(try frame.encoded(), Data(vector.bytes.prefix(frame.consumed)))
        XCTAssertThrowsError(try OPV1Frame.decodeExact(vector.bytes)) { error in
            XCTAssertEqual((error as? OPV1Error)?.code, "payload_length_mismatch")
        }

        let two = try OPV1VectorCorpus.named("two_packets_one_buffer")
        var framer = OPV1Framer()
        let packets = try framer.append(two.bytes)
        XCTAssertEqual(packets.map(\.type), [.ping, .pong])
        XCTAssertEqual(packets.first?.payload.count, 8)
        XCTAssertEqual(packets.last?.payload.count, 24)
    }
}
