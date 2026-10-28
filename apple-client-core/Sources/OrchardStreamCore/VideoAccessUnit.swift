import Foundation

public struct VideoAccessUnit: Sendable {
    public let ptsMicroseconds: UInt64
    public let isKeyframe: Bool
    public let data: Data

    public init(ptsMicroseconds: UInt64, isKeyframe: Bool, data: Data) {
        self.ptsMicroseconds = ptsMicroseconds
        self.isKeyframe = isKeyframe
        self.data = data
    }

    public init(payload: Data, flags: UInt8) throws {
        guard payload.count > 12, let pts: UInt64 = payload.unsignedBE(0),
            HostTimestamp.isSchedulable(pts)
        else {
            throw WireError.malformed("short video packet or invalid timestamp")
        }
        ptsMicroseconds = pts
        isKeyframe = (payload[payload.startIndex + 8] | flags) & 1 != 0
        data = Data(payload.dropFirst(12))
    }

    /// The 12-byte OPV1 video prefix followed by the access unit.
    ///
    /// Payload byte 8 is authoritative for the keyframe bit; the header flag
    /// mirrors it (`docs/design/opv1-wire.md` section 3.3).
    public var payload: Data {
        var encoded = Data()
        encoded.appendBE(ptsMicroseconds)
        encoded.append(isKeyframe ? 1 : 0)
        encoded.append(contentsOf: [0, 0, 0])
        encoded.append(data)
        return encoded
    }
}
