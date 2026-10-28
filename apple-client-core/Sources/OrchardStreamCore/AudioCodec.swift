import Foundation

/// OPV1 type 13 / OPV2 audio encoding byte.
public enum AudioEncoding: UInt8, Sendable {
    /// Interleaved signed 16-bit little-endian PCM.
    case pcm = 1
    /// Opus, 20 ms frames.
    case opus = 2

    /// Name used in the capabilities `audioCodecs` list.
    public var capabilityName: String {
        switch self {
        case .pcm: "pcm"
        case .opus: "opus"
        }
    }
}

/// Audio codec negotiation (control command 21).
///
/// The host lists what it can encode in capabilities `audioCodecs`. A client
/// that can decode Opus, and sees `"opus"` there, enables audio with value 2;
/// every other client keeps sending 1. Older hosts never list Opus, so they are
/// never asked for it, and older clients never send 2, so they keep PCM.
public enum AudioNegotiation {
    public static let off: UInt32 = 0
    public static let pcm: UInt32 = 1
    public static let opus: UInt32 = 2

    /// The control 21 value a client sends.
    public static func controlValue(enabled: Bool, clientDecodesOpus: Bool, hostCodecs: [String]?) -> UInt32 {
        guard enabled else { return off }
        return clientDecodesOpus && (hostCodecs ?? []).contains(AudioEncoding.opus.capabilityName) ? opus : pcm
    }

    /// The encoding a host uses for a control 21 value, or nil for "off".
    /// Unknown future values fall back to PCM, which every client decodes.
    public static func hostEncoding(controlValue: UInt32, hostEncodesOpus: Bool) -> AudioEncoding? {
        switch controlValue {
        case off: nil
        case opus where hostEncodesOpus: .opus
        default: .pcm
        }
    }
}

/// OPV1 type 13 with encoding 2 (Opus over the reliable connection).
///
/// The 16-byte audio header is the PCM one with encoding `2`; its reserved
/// `u16` carries the samples per frame (960 for 20 ms at 48 kHz). The body is
/// one or more `u16` length-prefixed Opus packets, consecutive from the PTS.
public struct OpusAudioPacket: Equatable, Sendable {
    public static let maxPacketBytes = 1275

    public let ptsMicroseconds: UInt64
    public let sampleRate: UInt32
    public let channels: UInt8
    public let samplesPerFrame: UInt16
    public let frames: [Data]

    public init(
        ptsMicroseconds: UInt64, sampleRate: UInt32 = 48_000, channels: UInt8 = 2,
        samplesPerFrame: UInt16 = 960, frames: [Data]
    ) {
        self.ptsMicroseconds = ptsMicroseconds
        self.sampleRate = sampleRate
        self.channels = channels
        self.samplesPerFrame = samplesPerFrame
        self.frames = frames
    }

    public var frameDurationMicroseconds: UInt32 {
        UInt32(UInt64(samplesPerFrame) * 1_000_000 / UInt64(max(1, sampleRate)))
    }

    public init(payload: Data) throws {
        guard payload.count > 16,
            let pts: UInt64 = payload.unsignedBE(0),
            HostTimestamp.isSchedulable(pts),
            let rate: UInt32 = payload.unsignedBE(8), [8_000, 12_000, 16_000, 24_000, 48_000].contains(rate),
            [1, 2].contains(payload[payload.startIndex + 12]),
            payload[payload.startIndex + 13] == AudioEncoding.opus.rawValue,
            let samples: UInt16 = payload.unsignedBE(14), samples > 0, UInt32(samples) <= rate / 5
        else { throw WireError.malformed("opus audio header") }
        var frames: [Data] = []
        var offset = 16
        while offset < payload.count {
            guard let length: UInt16 = payload.unsignedBE(offset), length > 0,
                Int(length) <= Self.maxPacketBytes, offset + 2 + Int(length) <= payload.count,
                frames.count < 10
            else { throw WireError.malformed("opus audio frame") }
            let start = payload.startIndex + offset + 2
            frames.append(Data(payload[start..<(start + Int(length))]))
            offset += 2 + Int(length)
        }
        self.init(
            ptsMicroseconds: pts, sampleRate: rate, channels: payload[payload.startIndex + 12],
            samplesPerFrame: samples, frames: frames)
    }

    public var payload: Data {
        var data = Data()
        data.appendBE(ptsMicroseconds)
        data.appendBE(sampleRate)
        data.append(channels)
        data.append(AudioEncoding.opus.rawValue)
        data.appendBE(samplesPerFrame)
        for frame in frames {
            data.appendBE(UInt16(frame.count))
            data.append(frame)
        }
        return data
    }
}

/// One Opus packet on the shared playout timeline.
public struct OpusFrame: Equatable, Sendable {
    public let ptsMicroseconds: UInt64
    public let sampleRate: UInt32
    public let channels: UInt8
    public let data: Data
    /// Frames the network lost immediately before this one (OPV2 only).
    public let lostBefore: UInt32

    public init(
        ptsMicroseconds: UInt64, sampleRate: UInt32 = 48_000, channels: UInt8 = 2,
        data: Data, lostBefore: UInt32 = 0
    ) {
        self.ptsMicroseconds = ptsMicroseconds
        self.sampleRate = sampleRate
        self.channels = channels
        self.data = data
        self.lostBefore = lostBefore
    }
}

extension OpusAudioPacket {
    /// The packets in order, each stamped with its own PTS.
    public var timedFrames: [OpusFrame] {
        let step = UInt64(frameDurationMicroseconds)
        return frames.enumerated().map { index, data in
            OpusFrame(
                ptsMicroseconds: ptsMicroseconds + UInt64(index) * step,
                sampleRate: sampleRate, channels: channels, data: data)
        }
    }
}

/// Audio handed to the player: PCM, or one Opus packet to decode first.
public enum ReceivedAudio: Sendable, Equatable {
    case pcm(AudioPacket)
    case opus(OpusFrame)

    /// Parses an OPV1 type 13 payload by its encoding byte. Unknown future
    /// encodings are skipped instead of being played as noise.
    public static func parse(payload: Data) throws -> [ReceivedAudio] {
        guard payload.count >= 16 else { throw WireError.malformed("audio header") }
        switch AudioEncoding(rawValue: payload[payload.startIndex + 13]) {
        case .pcm: return [.pcm(try AudioPacket(payload: payload))]
        case .opus: return try OpusAudioPacket(payload: payload).timedFrames.map(ReceivedAudio.opus)
        case nil: return []
        }
    }

    /// Receiver-side decode that drops an unusable packet and keeps the
    /// connection (D-14). An empty PCM body, a malformed header, or an unknown
    /// encoding yields an empty array; framing errors never reach this point.
    public static func decode(payload: Data) -> [ReceivedAudio] {
        (try? parse(payload: payload)) ?? []
    }
}
