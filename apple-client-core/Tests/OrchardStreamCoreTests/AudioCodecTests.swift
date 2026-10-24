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
