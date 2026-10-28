import Foundation

/// OPV1 type 13: u64 host PTS, u32 sample rate, u8 channels, u8 format (1),
/// u16 reserved, followed by interleaved little-endian signed 16-bit PCM.
public struct AudioPacket: Equatable, Sendable {
    public let ptsMicroseconds: UInt64
    public let sampleRate: UInt32
    public let channels: UInt8
    public let pcm: Data
    public var frameCount: Int { pcm.count / (Int(channels) * 2) }

    public init(payload: Data) throws {
        guard payload.count >= 16,
            let pts: UInt64 = payload.unsignedBE(0),
            HostTimestamp.isSchedulable(pts),
            let rate: UInt32 = payload.unsignedBE(8), [24_000, 44_100, 48_000].contains(rate),
            [1, 2].contains(payload[payload.startIndex + 12]),
            payload[payload.startIndex + 13] == 1
        else { throw WireError.malformed("audio format") }
        let channels = payload[payload.startIndex + 12]
        let pcm = Data(payload.dropFirst(16))
        guard !pcm.isEmpty, pcm.count.isMultiple(of: Int(channels) * 2),
            pcm.count <= Int(rate) * Int(channels) * 2 / 5
        else { throw WireError.malformed("audio length") }
        self.ptsMicroseconds = pts
        self.sampleRate = rate
        self.channels = channels
        self.pcm = pcm
    }
}
