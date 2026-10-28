import CoreMedia
import Foundation
import OrchardStreamCore

// App-level OPV1 policy for the macOS host. Framing, the packet type table,
// payload parsing, and header limits live in OrchardStreamCore
// (`docs/design/opv1-wire.md`); this file keeps only what the host owns.

let protocolVersion: UInt16 = 1

/// The wire allows a 16 MiB hello. The host keeps its historical 4096-byte
/// cap as application policy, not as a framing rule (D-05).
let maximumHelloPayload = 4096

/// Encode one frame through the shared implementation.
///
/// App payloads are bounded, so a failure here means a caller built an
/// impossible packet; it is dropped and logged instead of emitting a header
/// that disagrees with the bytes that follow.
func encodePacket(type: PacketType, flags: UInt8, seq: UInt32, payload: Data) -> Data {
    do {
        return try OPV1Frame(type: type, flags: flags, sequence: seq, payload: payload).encoded()
    } catch {
        log("cannot encode \(type.name) packet (\(payload.count) bytes): \(error)")
        return Data()
    }
}

func encodeHelloAck(
    status: AckStatus,
    codec: UInt8,
    width: UInt16,
    height: UInt16,
    fps: UInt16,
    displayID: UInt32,
    pointWidth: Float,
    pointHeight: Float,
    transport: UInt8 = 0,
    udpSourcePort: UInt16 = 0,
    uplinkFlags: UInt8 = 0
) -> Data {
    HelloAckPayload(
        status: status,
        codec: codec,
        width: width,
        height: height,
        fps: fps,
        displayID: displayID,
        pointWidth: pointWidth,
        pointHeight: pointHeight,
        transport: transport,
        udpSourcePort: udpSourcePort,
        uplinkFlags: uplinkFlags
    ).encoded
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
        // The pointer only covers `lengthAtOffset` bytes. This frame sends
        // `length` bytes from it, so refuse a chained buffer: the encoder's
        // staging block is one contiguous allocation, and anything else would
        // over-read here.
        guard status == kCMBlockBufferNoErr, let pointer, length > 0, lengthAtOffset == length else { return nil }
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

struct VideoFrame {
    let ptsMicros: UInt64
    /// Host monotonic capture time in microseconds (DispatchTime base).
    let captureHostUs: UInt64
    /// Host capture stage in microseconds, when it was measured.
    let captureUs: UInt32?
    /// Host encode stage in microseconds, when it was measured.
    let encodeUs: UInt32?
    let keyframe: Bool
    let buffer: FrameBuffer

    init(
        ptsMicros: UInt64,
        captureHostUs: UInt64,
        captureUs: UInt32? = nil,
        encodeUs: UInt32? = nil,
        keyframe: Bool,
        buffer: FrameBuffer
    ) {
        self.ptsMicros = ptsMicros
        self.captureHostUs = captureHostUs
        self.captureUs = captureUs
        self.encodeUs = encodeUs
        self.keyframe = keyframe
        self.buffer = buffer
    }

    init(
        ptsMicros: UInt64,
        captureHostUs: UInt64,
        captureUs: UInt32? = nil,
        encodeUs: UInt32? = nil,
        keyframe: Bool,
        data: Data
    ) {
        self.init(
            ptsMicros: ptsMicros, captureHostUs: captureHostUs,
            captureUs: captureUs, encodeUs: encodeUs,
            keyframe: keyframe, buffer: .data(data))
    }

    var data: Data { buffer.data }
    var count: Int { buffer.count }

    /// One type 3 frame: the access unit is wrapped by the shared payload model.
    func encode(type: PacketType, seq: UInt32) throws -> Data {
        let accessUnit = VideoAccessUnit(
            ptsMicroseconds: ptsMicros, isKeyframe: keyframe, data: data)
        return try OPV1Frame(
            type: type,
            flags: keyframe ? VideoFlags.keyframe.rawValue : 0,
            sequence: seq,
            payload: accessUnit.payload
        ).encoded()
    }
}
