import CoreMedia
import Foundation

// OynaStream Video v1 — wire format shared with the native clients
// (crates/protocol). All integers are big-endian.
//
// Packet header (16 bytes):
//   0..4   magic "OYN1"
//   4      type
//   5      flags
//   6..8   reserved
//   8..12  seq
//   12..16 payload length
//
// Every stream starts with a `hello` packet from the client, answered by a
// `helloAck`. Video packets carry a 12-byte payload prefix (pts + key flag)
// followed by an H.264 (codec 1) or HEVC (codec 2) Annex-B access unit.

let protocolMagic: [UInt8] = [0x4F, 0x59, 0x4E, 0x31] // "OYN1"
let protocolVersion: UInt16 = 1
let packetHeaderSize = 16

enum PacketType: UInt8 {
    case hello = 1
    case helloAck = 2
    case video = 3
    case mouse = 4
    case key = 5
    case control = 6
    case ping = 7
    case pong = 8
    case nack = 9
    case feedback = 10
    case timing = 11
    case capabilities = 12
    case audio = 13
    case clipboard = 14
    case notice = 15
    case trust = 17
    case approvalRequest = 18
    case approval = 19
    case touch = 30
    case pen = 31
    case padState = 38
    case padConnect = 39
    case padAssign = 40
    case rumble = 41
    case unknown = 255
}

enum VideoFlags: UInt8 {
    case keyframe = 1
}

enum MouseAction: UInt8 {
    case move = 0
    case down = 1
    case up = 2
    case scroll = 3
    case relative = 4
}

enum MouseButton: UInt8 {
    case left = 1
    case right = 2
    case middle = 4
}

enum ControlCommand: UInt8 {
    case requestKeyframe = 1
    case setBitrate = 2
    case setFps = 3
    case capabilities = 20
    case audio = 21
    case selectDisplay = 22
    case clipboardRead = 23
}

enum AckStatus: UInt8 {
    case ok = 0
    case busy = 1
    case unsupported = 2
    case badRequest = 3
}

struct ByteWriter {
    private(set) var data = Data()

    mutating func u8(_ value: UInt8) {
        data.append(value)
    }

    mutating func u16(_ value: UInt16) {
        data.append(UInt8((value >> 8) & 0xFF))
        data.append(UInt8(value & 0xFF))
    }

    mutating func u32(_ value: UInt32) {
        data.append(UInt8((value >> 24) & 0xFF))
        data.append(UInt8((value >> 16) & 0xFF))
        data.append(UInt8((value >> 8) & 0xFF))
        data.append(UInt8(value & 0xFF))
    }

    mutating func u64(_ value: UInt64) {
        data.append(UInt8((value >> 56) & 0xFF))
        data.append(UInt8((value >> 48) & 0xFF))
        data.append(UInt8((value >> 40) & 0xFF))
        data.append(UInt8((value >> 32) & 0xFF))
        data.append(UInt8((value >> 24) & 0xFF))
        data.append(UInt8((value >> 16) & 0xFF))
        data.append(UInt8((value >> 8) & 0xFF))
        data.append(UInt8(value & 0xFF))
    }

    mutating func bytes(_ value: Data) {
        data.append(value)
    }

    mutating func i16(_ value: Int16) {
        u16(UInt16(bitPattern: value))
    }

    mutating func f32(_ value: Float) {
        u32(value.bitPattern)
    }

    mutating func raw(_ bytes: [UInt8]) {
        data.append(contentsOf: bytes)
    }

    mutating func append(_ other: Data) {
        data.append(other)
    }
}

struct ByteReader {
    private let bytes: [UInt8]
    private var offset = 0

    init(_ data: Data) {
        bytes = [UInt8](data)
    }

    var remaining: Int {
        bytes.count - offset
    }

    mutating func u8() -> UInt8? {
        guard offset < bytes.count else { return nil }
        defer { offset += 1 }
        return bytes[offset]
    }

    mutating func u16() -> UInt16? {
        guard offset + 2 <= bytes.count else { return nil }
        defer { offset += 2 }
        return (UInt16(bytes[offset]) << 8) | UInt16(bytes[offset + 1])
    }

    mutating func u32() -> UInt32? {
        guard offset + 4 <= bytes.count else { return nil }
        defer { offset += 4 }
        return (UInt32(bytes[offset]) << 24) |
            (UInt32(bytes[offset + 1]) << 16) |
            (UInt32(bytes[offset + 2]) << 8) |
            UInt32(bytes[offset + 3])
    }

    mutating func u64() -> UInt64? {
        guard let high = u32(), let low = u32() else { return nil }
        return (UInt64(high) << 32) | UInt64(low)
    }

    mutating func i16() -> Int16? {
        guard let raw = u16() else { return nil }
        return Int16(bitPattern: raw)
    }

    mutating func f32() -> Float? {
        guard let raw = u32() else { return nil }
        return Float(bitPattern: raw)
    }

    mutating func skip(_ count: Int) -> Bool {
        guard offset + count <= bytes.count else { return false }
        offset += count
        return true
    }
}

struct PacketHeader {
    let type: PacketType
    let flags: UInt8
    let seq: UInt32
    let length: UInt32

    static func parse(_ data: Data) -> PacketHeader? {
        guard data.count >= packetHeaderSize else { return nil }
        let bytes = [UInt8](data)
        guard Array(bytes[0..<4]) == protocolMagic else { return nil }
        let type = PacketType(rawValue: bytes[4]) ?? .unknown
        let seq = (UInt32(bytes[8]) << 24) |
            (UInt32(bytes[9]) << 16) |
            (UInt32(bytes[10]) << 8) |
            UInt32(bytes[11])
        let length = (UInt32(bytes[12]) << 24) |
            (UInt32(bytes[13]) << 16) |
            (UInt32(bytes[14]) << 8) |
            UInt32(bytes[15])
        return PacketHeader(type: type, flags: bytes[5], seq: seq, length: length)
    }
}

func encodePacket(type: PacketType, flags: UInt8, seq: UInt32, payload: Data) -> Data {
    var writer = ByteWriter()
    writer.raw(protocolMagic)
    writer.u8(type.rawValue)
    writer.u8(flags)
    writer.u16(0)
    writer.u32(seq)
    writer.u32(UInt32(payload.count))
    writer.append(payload)
    return writer.data
}

struct HelloRequest {
    let version: UInt16
    let codec: UInt8
    /// Bit 0 asks the host to switch the main display to the requested fps.
    /// Bit 1 requests OYN2 UDP video and carries the two trailing fields.
    let flags: UInt8
    let desiredWidth: UInt16
    let desiredHeight: UInt16
    let fps: UInt16
    let bitrateKbps: UInt32
    /// Optional per-session constant-quality target (0...100, encoded as a
    /// single trailing byte). Older clients omit it and get the host default.
    let qualityPercent: UInt8?
    /// Optional client UDP port for OYN2 media, present when flag bit 1 is set.
    let udpPort: UInt16?
    /// Optional client session id for OYN2 media.
    let udpSession: UInt32?

    var matchDisplayRefresh: Bool {
        flags & 0x01 != 0
    }

    var useUdp: Bool {
        flags & 0x02 != 0
    }

    /// The client can derive per-session media keys from the TLS exporter.
    var wantsSessionKeys: Bool {
        flags & 0x04 != 0
    }

    static func parse(_ payload: Data) -> HelloRequest? {
        var reader = ByteReader(payload)
        guard let version = reader.u16(),
              let codec = reader.u8(),
              let flags = reader.u8(),
              let width = reader.u16(),
              let height = reader.u16(),
              let fps = reader.u16(),
              let bitrate = reader.u32()
        else {
            return nil
        }
        // Backward compatible: v1 clients end at byte 14. A trailing zero
        // means "use the host's --quality default".
        let quality = reader.u8()
        var udpPort: UInt16?
        var udpSession: UInt32?
        if flags & 0x02 != 0 {
            guard let port = reader.u16(), let session = reader.u32() else {
                return nil
            }
            udpPort = port
            udpSession = session
        }
        return HelloRequest(version: version,
                            codec: codec,
                            flags: flags,
                            desiredWidth: width,
                            desiredHeight: height,
                            fps: fps,
                            bitrateKbps: bitrate,
                            qualityPercent: (quality ?? 0) > 0 ? quality : nil,
                            udpPort: udpPort,
                            udpSession: udpSession)
    }
}

func encodeHelloAck(status: AckStatus,
                    codec: UInt8,
                    width: UInt16,
                    height: UInt16,
                    fps: UInt16,
                    displayID: UInt32,
                    pointWidth: Float,
                    pointHeight: Float,
                    transport: UInt8 = 0,
                    udpSourcePort: UInt16 = 0,
                    uplinkFlags: UInt8 = 0,
                    sessionNonce: Data? = nil) -> Data {
    var writer = ByteWriter()
    writer.u8(status.rawValue)
    writer.u8(codec)
    writer.u16(width)
    writer.u16(height)
    writer.u16(fps)
    writer.u32(displayID)
    writer.f32(pointWidth)
    writer.f32(pointHeight)
    writer.u8(transport) // 0 = OYN1 TCP video, 1 = OYN2 UDP video
    writer.u8(0)         // pointer coordinates are in video pixels
    writer.u16(udpSourcePort)
    // UDP uplink capabilities (bit 0: sealed NACK datagrams to udpSourcePort).
    // Clients that predate it read at most 24 bytes.
    writer.u8(uplinkFlags)
    if let sessionNonce {
        writer.bytes(sessionNonce)
    }
    return writer.data
}

/// A retained VideoToolbox-adjacent staging buffer. The block owns its bytes;
/// keeping this object alive is the Swift side of the sender handoff.
final class RetainedFrameBlock {
    let block: CMBlockBuffer
    let length: Int
    let pointer: UnsafeRawPointer

    init?(block: CMBlockBuffer) {
        var length = 0
        var lengthAtOffset = 0
        var pointer: UnsafeMutablePointer<Int8>?
        let status = CMBlockBufferGetDataPointer(
            block,
            atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset,
            totalLengthOut: &length,
            dataPointerOut: &pointer
        )
        guard status == kCMBlockBufferNoErr, let pointer, length > 0 else { return nil }
        self.block = block
        self.length = length
        self.pointer = UnsafeRawPointer(pointer)
    }
}

enum FrameBuffer {
    case data(Data)
    case block(RetainedFrameBlock)

    var count: Int {
        switch self {
        case .data(let data): data.count
        case .block(let block): block.length
        }
    }

    var data: Data {
        switch self {
        case .data(let data): data
        case .block(let block): Data(bytes: block.pointer, count: block.length)
        }
    }

    var block: RetainedFrameBlock? {
        if case .block(let block) = self { return block }
        return nil
    }
}

public struct VideoFrame {
    public let ptsMicros: UInt64
    /// Host monotonic capture time in microseconds (DispatchTime base).
    public let captureHostUs: UInt64
    public let keyframe: Bool
    let buffer: FrameBuffer


    init(ptsMicros: UInt64, captureHostUs: UInt64, keyframe: Bool, buffer: FrameBuffer) {
        self.ptsMicros = ptsMicros
        self.captureHostUs = captureHostUs
        self.keyframe = keyframe
        self.buffer = buffer
    }

    init(ptsMicros: UInt64, captureHostUs: UInt64, keyframe: Bool, data: Data) {
        self.init(ptsMicros: ptsMicros, captureHostUs: captureHostUs,
                  keyframe: keyframe, buffer: .data(data))
    }

    public var data: Data { buffer.data }
    public var count: Int { buffer.count }

    func encode(type: PacketType, seq: UInt32) -> Data {
        var writer = ByteWriter()
        writer.u64(ptsMicros)
        writer.u8(keyframe ? VideoFlags.keyframe.rawValue : 0)
        writer.u8(0)
        writer.u16(0)
        writer.append(data)
        return encodePacket(type: type, flags: keyframe ? 1 : 0, seq: seq, payload: writer.data)
    }
}

struct MouseEvent {
    let x: UInt16
    let y: UInt16
    let buttons: UInt8
    let action: MouseAction
    let scrollX: Int16
    let scrollY: Int16

    static func parse(_ payload: Data) -> MouseEvent? {
        var reader = ByteReader(payload)
        guard let x = reader.u16(),
              let y = reader.u16(),
              let buttons = reader.u8(),
              let rawAction = reader.u8(),
              let action = MouseAction(rawValue: rawAction),
              let _ = reader.u16(),
              let scrollX = reader.i16(),
              let scrollY = reader.i16()
        else {
            return nil
        }
        return MouseEvent(x: x, y: y, buttons: buttons, action: action,
                          scrollX: scrollX, scrollY: scrollY)
    }
}

struct KeyEvent {
    let down: Bool
    let keysym: UInt32

    static func parse(_ payload: Data) -> KeyEvent? {
        var reader = ByteReader(payload)
        guard let down = reader.u8(),
              let _ = reader.u8(),
              let keysym = reader.u32()
        else {
            return nil
        }
        return KeyEvent(down: down != 0, keysym: keysym)
    }
}

struct ControlEvent {
    let command: ControlCommand
    let value: UInt32

    static func parse(_ payload: Data) -> ControlEvent? {
        var reader = ByteReader(payload)
        guard let raw = reader.u8(),
              let command = ControlCommand(rawValue: raw)
        else {
            return nil
        }
        let value = reader.u32() ?? 0
        return ControlEvent(command: command, value: value)
    }
}

struct NackEvent {
    let frameID: UInt32
    let fecGroupID: UInt16
    let indices: [UInt8]

    static func parse(_ payload: Data) -> NackEvent? {
        var reader = ByteReader(payload)
        guard let frameID = reader.u32(),
              let group = reader.u16(),
              let count = reader.u8(),
              count > 0,
              reader.remaining >= Int(count)
        else {
            return nil
        }
        var indices: [UInt8] = []
        indices.reserveCapacity(Int(count))
        for _ in 0..<count {
            guard let index = reader.u8() else { return nil }
            indices.append(index)
        }
        guard reader.remaining == 0 else { return nil }
        return NackEvent(frameID: frameID, fecGroupID: group, indices: indices)
    }
}

struct FeedbackEvent {
    let receivedPackets: UInt32
    let lostPackets: UInt32
    let nackRequests: UInt32
    let fecRecoveredPackets: UInt32
    let rttMs: UInt32
    let arrivalGapP95Ms: UInt32
    let decodeQueue: UInt16
    let playoutQueue: UInt16

    static func parse(_ payload: Data) -> FeedbackEvent? {
        var reader = ByteReader(payload)
        guard let received = reader.u32(),
              let lost = reader.u32(),
              let nacks = reader.u32(),
              let recovered = reader.u32(),
              let rtt = reader.u32(),
              let gap = reader.u32(),
              let decodeQueue = reader.u16(),
              let playoutQueue = reader.u16()
        else {
            return nil
        }
        return FeedbackEvent(receivedPackets: received,
                             lostPackets: lost,
                             nackRequests: nacks,
                             fecRecoveredPackets: recovered,
                             rttMs: rtt,
                             arrivalGapP95Ms: gap,
                             decodeQueue: decodeQueue,
                             playoutQueue: playoutQueue)
    }
}
