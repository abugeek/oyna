import Foundation
import Testing

@testable import OrchardStreamCore

@Test func opusIsUsedOnlyWhenBothSidesAdvertiseIt() {
    // Client side: value 2 needs a decoder and the host's advertisement.
    #expect(AudioNegotiation.controlValue(enabled: true, clientDecodesOpus: true, hostCodecs: ["pcm", "opus"]) == 2)
    #expect(AudioNegotiation.controlValue(enabled: true, clientDecodesOpus: true, hostCodecs: nil) == 1, "older host")
    #expect(AudioNegotiation.controlValue(enabled: true, clientDecodesOpus: true, hostCodecs: ["pcm"]) == 1)
    #expect(AudioNegotiation.controlValue(enabled: true, clientDecodesOpus: false, hostCodecs: ["opus"]) == 1)
    #expect(AudioNegotiation.controlValue(enabled: false, clientDecodesOpus: true, hostCodecs: ["opus"]) == 0)

    // Host side: older clients send 1 and keep PCM.
    #expect(AudioNegotiation.hostEncoding(controlValue: 0, hostEncodesOpus: true) == nil)
    #expect(AudioNegotiation.hostEncoding(controlValue: 1, hostEncodesOpus: true) == .pcm)
    #expect(AudioNegotiation.hostEncoding(controlValue: 2, hostEncodesOpus: true) == .opus)
    #expect(AudioNegotiation.hostEncoding(controlValue: 2, hostEncodesOpus: false) == .pcm, "no encoder")
    #expect(AudioNegotiation.hostEncoding(controlValue: 7, hostEncodesOpus: true) == .pcm, "unknown value")
}

@Test func capabilitiesCarryAudioCodecsAndOlderJSONStillDecodes() throws {
    let features = HostFeatures(audio: true, audioCodecs: ["pcm", "opus"])
    let decoded = try JSONDecoder().decode(HostFeatures.self, from: JSONEncoder().encode(features))
    #expect(decoded.audioCodecs == ["pcm", "opus"])
    let legacy = Data(#"{"version":1,"audio":true,"clipboard":true,"displays":[]}"#.utf8)
    #expect(try JSONDecoder().decode(HostFeatures.self, from: legacy).audioCodecs == nil)
}

@Test func opusTcpPacketRoundTripsAndRejectsMalformedPayloads() throws {
    let packet = OpusAudioPacket(ptsMicroseconds: 1_234_567, frames: [Data([0xFC, 1, 2]), Data([0xFC, 3])])
    let payload = packet.payload
    #expect(payload.count == 16 + 2 + 3 + 2 + 2)
    #expect(payload[13] == 2, "encoding byte")
    #expect(payload[14] == 0x03 && payload[15] == 0xC0, "960 samples per frame")
    let decoded = try OpusAudioPacket(payload: payload)
    #expect(decoded == packet)
    #expect(decoded.frameDurationMicroseconds == 20_000)

    // A PCM client rejects it rather than playing Opus bytes as noise.
    #expect(throws: WireError.self) { try AudioPacket(payload: payload) }
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: payload.dropLast()) }
    var pcm = payload
    pcm[13] = 1
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: pcm) }
    #expect(throws: WireError.self) { try OpusAudioPacket(payload: payload.prefix(16)) }
}

@Test func audioPayloadsDispatchOnTheEncodingByte() throws {
    // PCM keeps the existing path.
    var pcm = Data()
    pcm.appendBE(UInt64(5_000))
    pcm.appendBE(UInt32(48_000))
    pcm.append(2)
    pcm.append(1)
    pcm.appendBE(UInt16(0))
    pcm.append(Data(repeating: 0, count: 960 * 4))
    guard case .pcm(let packet) = try #require(try ReceivedAudio.parse(payload: pcm).first) else {
        Issue.record("PCM payload was not parsed as PCM")
        return
    }
    #expect(packet.frameCount == 960)

    // Opus fans out into one frame per packet, 20 ms apart.
    let opus = OpusAudioPacket(ptsMicroseconds: 1_000_000, frames: [Data([0xFC, 1]), Data([0xFC, 2]), Data([0xFC, 3])])
    let frames = try ReceivedAudio.parse(payload: opus.payload)
    #expect(
        frames == [
            .opus(OpusFrame(ptsMicroseconds: 1_000_000, data: Data([0xFC, 1]))),
            .opus(OpusFrame(ptsMicroseconds: 1_020_000, data: Data([0xFC, 2]))),
            .opus(OpusFrame(ptsMicroseconds: 1_040_000, data: Data([0xFC, 3]))),
        ])

    // A future encoding is ignored; truncated or malformed payloads fail.
    var future = opus.payload
    future[13] = 9
    #expect(try ReceivedAudio.parse(payload: future).isEmpty)
    #expect(throws: WireError.self) { try ReceivedAudio.parse(payload: opus.payload.prefix(10)) }
    #expect(throws: WireError.self) { try ReceivedAudio.parse(payload: opus.payload.dropLast()) }
}
