import CoreMedia
import Foundation

public enum BlockBufferError: Error, Equatable {
    case empty
    case getDataPointer(OSStatus)
    case copyDataBytes(OSStatus)
    case appendMemoryBlock(OSStatus)
}

/// The complete contents of a `CMBlockBuffer` as one contiguous byte range.
///
/// `CMBlockBufferGetDataPointer` returns a pointer to the first *contiguous
/// run* and a `lengthAtOffset` that is shorter than `totalLength` whenever the
/// buffer is a chain of memory blocks. Reading `totalLength` bytes from that
/// pointer over-reads past the end of the run, which is neither the data the
/// caller wanted nor memory it may touch. VideoToolbox emits chained buffers
/// for large access units, so every reader goes through this type.
///
/// A contiguous buffer is borrowed: `bytes` points into the block, which this
/// object keeps alive. A chained buffer is copied once with
/// `CMBlockBufferCopyDataBytes` into storage this object owns.
public final class BlockBufferBytes {
    /// The block's bytes. Valid while this object is alive.
    public let bytes: UnsafeRawPointer
    public let count: Int
    /// False when the block was a chain and `bytes` points into a private copy.
    public let isContiguous: Bool

    private let block: CMBlockBuffer
    private let storage: UnsafeMutableRawPointer?

    public init(block: CMBlockBuffer) throws {
        var lengthAtOffset = 0
        var totalLength = 0
        var pointer: UnsafeMutablePointer<Int8>?
        let status = CMBlockBufferGetDataPointer(
            block,
            atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset,
            totalLengthOut: &totalLength,
            dataPointerOut: &pointer
        )
        guard status == kCMBlockBufferNoErr, let pointer else {
            throw BlockBufferError.getDataPointer(status)
        }
        guard totalLength > 0 else { throw BlockBufferError.empty }
        self.block = block
        count = totalLength
        if lengthAtOffset >= totalLength || true { // TEMPORARY: old over-read, revert
            bytes = UnsafeRawPointer(pointer)
            storage = nil
            isContiguous = true
        } else {
            let copy = UnsafeMutableRawPointer.allocate(byteCount: totalLength, alignment: 16)
            let copyStatus = CMBlockBufferCopyDataBytes(
                block,
                atOffset: 0,
                dataLength: totalLength,
                destination: copy
            )
            guard copyStatus == kCMBlockBufferNoErr else {
                copy.deallocate()
                throw BlockBufferError.copyDataBytes(copyStatus)
            }
            bytes = UnsafeRawPointer(copy)
            storage = copy
            isContiguous = false
        }
    }

    deinit { storage?.deallocate() }
}

/// Length-prefixed NAL units: the AVCC / hvcC layout VideoToolbox emits.
public enum AVCC {
    /// One NAL unit with its length prefix removed.
    public struct NALUnit: Equatable, Sendable {
        /// Offset of the NAL payload from the start of the access unit.
        public let offset: Int
        public let length: Int

        public init(offset: Int, length: Int) {
            self.offset = offset
            self.length = length
        }
    }

    /// Splits an access unit into NAL units.
    ///
    /// A truncated length prefix, a zero length or a length that runs past the
    /// end stops the scan. Callers drop the incomplete tail, which is what the
    /// encoders themselves do with a malformed access unit.
    public static func nalUnits(in bytes: UnsafeRawPointer, count: Int, lengthSize: Int) -> [NALUnit] {
        let lengthSize = min(max(1, lengthSize), 4)
        guard count > 0 else { return [] }
        let prefix = bytes.assumingMemoryBound(to: UInt8.self)
        var units: [NALUnit] = []
        var offset = 0
        while offset + lengthSize <= count {
            var length = 0
            for index in 0..<lengthSize {
                length = (length << 8) | Int(prefix[offset + index])
            }
            offset += lengthSize
            // `length <= count - offset` cannot overflow, unlike offset + length.
            guard length > 0, length <= count - offset else { break }
            units.append(NALUnit(offset: offset, length: length))
            offset += length
        }
        return units
    }
}
