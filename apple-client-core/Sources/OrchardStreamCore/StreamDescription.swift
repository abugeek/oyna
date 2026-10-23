import Foundation

public struct StreamDescription: Sendable {
    public let codec: VideoCodec
    public let width: UInt16
    public let height: UInt16
    public let fps: UInt16
    public let transport: UInt8
    public let displayID: UInt32

    public init(ack: Data) throws {
        guard ack.count >= 21 else { throw WireError.malformed("short helloAck") }
        let bytes = [UInt8](ack)
        guard bytes[0] == 0 else { throw WireError.rejected(bytes[0]) }
        guard let codec = VideoCodec(rawValue: bytes[1]),
              let width: UInt16 = ack.unsignedBE(2), width > 0,
              let height: UInt16 = ack.unsignedBE(4), height > 0,
              let fps: UInt16 = ack.unsignedBE(6), fps > 0,
              bytes[20] <= 1 else { throw WireError.malformed("unsupported helloAck values or transport") }
        self.codec = codec
        self.width = width
        self.height = height
        self.fps = fps
        self.transport = bytes[20]
        self.displayID = ack.unsignedBE(8) ?? 0
    }
}
