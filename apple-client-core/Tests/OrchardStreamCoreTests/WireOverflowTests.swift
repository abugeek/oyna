import Foundation
import Testing

@testable import OrchardStreamCore

// Decode boundaries must reject values a client cannot represent, instead of
// trapping later in an `Int64(...)` conversion (SWIFT-04). A host PTS is
// scheduled as `CMTime(value: pts, timescale: 1_000_000)`, whose value type is
// `Int64`, so anything above `Int64.max` has to be dropped at the boundary.

private let maximumPTS = HostTimestamp.maximumMicroseconds

/// OPV1 type 13 PCM payload: 16-byte header plus two stereo frames of silence.
private func pcmPayload(pts: UInt64) -> Data {
    var payload = Data()
    payload.appendBE(pts)
    payload.appendBE(UInt32(48_000))
    payload.append(contentsOf: [2, 1])  // stereo, encoding 1 (PCM)
    payload.appendBE(UInt16(0))
    payload.append(contentsOf: [0, 0, 0, 0])
    return payload
}

/// OPV1 type 13 Opus payload: 16-byte header plus one 3-byte packet.
private func opusPayload(pts: UInt64) -> Data {
    var payload = Data()
    payload.appendBE(pts)
    payload.appendBE(UInt32(48_000))
    payload.append(contentsOf: [2, 2])  // stereo, encoding 2 (Opus)
    payload.appendBE(UInt16(960))
    payload.appendBE(UInt16(3))
    payload.append(contentsOf: [0xAA, 0xBB, 0xCC])
    return payload
}

@Test func audioRejectsWireTimestampsAboveCMTimeRange() throws {
    #expect(throws: WireError.self) { try AudioPacket(payload: pcmPayload(pts: UInt64.max)) }
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: opusPayload(pts: UInt64.max)) }
    #expect(throws: WireError.self) { try ReceivedAudio.parse(payload: pcmPayload(pts: UInt64.max)) }
    #expect(throws: WireError.self) { try ReceivedAudio.parse(payload: opusPayload(pts: UInt64.max)) }
    // One microsecond past the largest representable timestamp is rejected too.
    #expect(throws: WireError.self) { try AudioPacket(payload: pcmPayload(pts: maximumPTS + 1)) }
    // The boundary itself is representable and stays accepted.
    let boundary = try AudioPacket(payload: pcmPayload(pts: maximumPTS))
    #expect(boundary.ptsMicroseconds == maximumPTS)
    #expect(try OpusAudioPacket(payload: opusPayload(pts: maximumPTS)).ptsMicroseconds == maximumPTS)
}

@Test func videoRejectsWireTimestampsAboveCMTimeRange() throws {
    var payload = Data()
    payload.appendBE(UInt64.max)
    payload.append(contentsOf: [0, 0, 0, 0, 0, 0, 1, 0x65])
    #expect(throws: WireError.self) { try VideoAccessUnit(payload: payload, flags: 0) }
}

@Test func audioRejectsTruncatedHeaders() {
    #expect(throws: WireError.self) { try AudioPacket(payload: Data(pcmPayload(pts: 1).prefix(15))) }
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: Data(opusPayload(pts: 1).prefix(16))) }
    #expect(throws: WireError.self) { try ReceivedAudio.parse(payload: Data(opusPayload(pts: 1).prefix(15))) }
    // A header with no PCM body is not playable.
    #expect(throws: WireError.self) { try AudioPacket(payload: Data(pcmPayload(pts: 1).prefix(16))) }
}

@Test func opusAudioRejectsFrameOffsetsPastTheEnd() {
    let valid = opusPayload(pts: 1)
    // The length prefix claims 32767 bytes but only three follow it.
    var overlong = valid
    overlong[16] = 0x7F
    overlong[17] = 0xFF
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: overlong) }
    // The length prefix is complete but its body is missing.
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: Data(valid.prefix(18))) }
    // A zero-length packet cannot be decoded.
    var empty = valid
    empty[16] = 0
    empty[17] = 0
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: empty) }
    // More packets than one datagram is allowed to carry.
    var flood = valid
    for _ in 0..<11 { flood.append(Data([0, 1, 0xAA])) }
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: flood) }
}
