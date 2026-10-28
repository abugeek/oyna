import Foundation

public struct StreamDescription: Sendable {
    public let codec: VideoCodec
    public let width: UInt16
    public let height: UInt16
    public let fps: UInt16
    public let transport: UInt8
    public let displayID: UInt32
    /// Host desktop size in points, when the host reports it. This can differ
    /// from the encoded video size (for example a 720p stream of a 4K desktop).
    public let pointWidth: UInt16
    public let pointHeight: UInt16
    /// 0 = absolute pointer coordinates are video pixels, 1 = desktop points.
    public let inputSpace: UInt8
    /// Host UDP sender source port, or 0 when the ACK predates the field.
    /// Clients punch this port from their media socket to open the return path
    /// through a NAT or AP that filters unsolicited datagrams.
    public let udpSourcePort: UInt16
    /// The host reads sealed NACK datagrams on `udpSourcePort` (helloAck byte
    /// 24 bit 0). Older hosts send a 24-byte ACK, so their NACKs stay on TCP.
    public let supportsUplinkNack: Bool

    /// Byte offset of the uplink capability flags in the hello ACK.
    public static let uplinkFlagsOffset = 24
    /// Uplink flag: the host accepts sealed UDP NACKs.
    public static let uplinkNack: UInt8 = 0x01

    /// Width expected in absolute mouse packets.
    public var inputWidth: UInt16 { inputSpace == 1 ? pointWidth : width }

    /// Height expected in absolute mouse packets.
    public var inputHeight: UInt16 { inputSpace == 1 ? pointHeight : height }

    public init(ack: Data) throws {
        guard ack.count >= 21 else { throw WireError.malformed("short helloAck") }
        let bytes = [UInt8](ack)
        guard bytes[0] == 0 else { throw WireError.rejected(bytes[0]) }
        guard let codec = VideoCodec(rawValue: bytes[1]),
            let width: UInt16 = ack.unsignedBE(2), width > 0,
            let height: UInt16 = ack.unsignedBE(4), height > 0,
            let fps: UInt16 = ack.unsignedBE(6), fps > 0,
            bytes[20] <= 1
        else { throw WireError.malformed("unsupported helloAck values or transport") }
        self.codec = codec
        self.width = width
        self.height = height
        self.fps = fps
        self.transport = bytes[20]
        self.displayID = ack.unsignedBE(8) ?? 0
        // Older ACKs end at byte 21 and use the video size for input. The
        // current ACK appends both point dimensions and the input-space byte.
        let reportedPointWidth = bytes.count >= 20 ? ack.floatBE(12) : nil
        let reportedPointHeight = bytes.count >= 20 ? ack.floatBE(16) : nil
        let reportedW = reportedPointWidth.flatMap {
            (0.5..<Double(UInt16.max)).contains(Double($0))
                ? UInt16(Double($0).rounded())
                : nil
        }
        let reportedH = reportedPointHeight.flatMap {
            (0.5..<Double(UInt16.max)).contains(Double($0))
                ? UInt16(Double($0).rounded())
                : nil
        }
        let pointWidth = reportedW ?? width
        let pointHeight = reportedH ?? height
        let inputSpace = bytes.count > 21 ? bytes[21] : 0
        guard inputSpace <= 1 else { throw WireError.malformed("unsupported input space") }
        self.pointWidth = pointWidth
        self.pointHeight = pointHeight
        self.inputSpace = inputSpace
        self.udpSourcePort = bytes.count >= 24 ? ack.unsignedBE(22) ?? 0 : 0
        self.supportsUplinkNack =
            transport == 1 && udpSourcePort != 0
            && bytes.count > Self.uplinkFlagsOffset
            && bytes[Self.uplinkFlagsOffset] & Self.uplinkNack != 0
    }
}
