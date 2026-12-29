import CoreMedia
import Foundation

public enum AnnexBError: Error, Equatable {
    case emptyAccessUnit
    case blockBufferCreation(OSStatus)
    case blockBufferPointer(OSStatus)
}

public enum AnnexB {
    /// Accept both 3- and 4-byte delimiters. End a NAL at the next delimiter's
    /// beginning, not its payload start (the original spike included that delimiter).
    public static func split(_ data: Data) -> [Data] {
        var units: [Data] = []
        forEachNAL(data) { pointer, length, _ in
            units.append(Data(bytes: pointer, count: length))
            return true
        }
        return units
    }

    /// Copy only the first set of each required type, in VideoToolbox order.
    /// Most IDRs carry every set before the first slice. Stop at its delimiter.
    public static func parameterSets(in data: Data, codec: VideoCodec) -> [Data] {
        let types = codec.parameterSetTypes
        guard !types.isEmpty else { return [] }
        var sets = [Data?](repeating: nil, count: types.count)
        forEachNAL(data) { pointer, length, byte in
            guard let i = types.firstIndex(of: codec.nalType(byte)), sets[i] == nil else { return true }
            sets[i] = Data(bytes: pointer, count: length)
            return sets.contains(nil)
        }
        return sets.compactMap { $0 }
    }

    public static func lengthPrefixed(_ units: [Data], codec: VideoCodec) -> Data {
        var output = Data()
        for unit in units {
            guard let byte = unit.first, !codec.parameterSetTypes.contains(codec.nalType(byte)) else { continue }
            output.appendBE(UInt32(unit.count))
            output.append(unit)
        }
        return output
    }

    /// Converts Annex-B directly into the AVCC CMBlockBuffer that
    /// VideoToolbox consumes. Parsing is done in place over the source Data;
    /// the only copy is the final write into the block buffer.
    public static func makeAVCCBlockBuffer(
        _ data: Data,
        codec: VideoCodec
    ) throws -> (CMBlockBuffer, Int) {
        var total = 0
        forEachNAL(data) { _, length, byte in
            if !codec.parameterSetTypes.contains(codec.nalType(byte)) {
                total += 4 + length
            }
            return true
        }
        guard total > 0 else { throw AnnexBError.emptyAccessUnit }

        var block: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: total,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: total,
            // Nil memoryBlock needs AssureMemoryNow so the allocator actually
            // provides storage before GetDataPointer.
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &block
        )
        guard createStatus == kCMBlockBufferNoErr, let block else {
            throw AnnexBError.blockBufferCreation(createStatus)
        }

        var lengthAtOffset = 0
        var totalLength = 0
        var rawPointer: UnsafeMutablePointer<Int8>?
        let pointerStatus = CMBlockBufferGetDataPointer(
            block,
            atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset,
            totalLengthOut: &totalLength,
            dataPointerOut: &rawPointer
        )
        guard pointerStatus == kCMBlockBufferNoErr, let rawPointer else {
            throw AnnexBError.blockBufferPointer(pointerStatus)
        }
        let destination = UnsafeMutableRawPointer(rawPointer)
        var offset = 0
        forEachNAL(data) { pointer, length, byte in
            if codec.parameterSetTypes.contains(codec.nalType(byte)) { return true }
            var bigEndianLength = UInt32(length).bigEndian
            withUnsafeBytes(of: &bigEndianLength) { bytes in
                destination.advanced(by: offset).copyMemory(from: bytes.baseAddress!, byteCount: 4)
            }
            destination.advanced(by: offset + 4).copyMemory(from: pointer, byteCount: length)
            offset += 4 + length
            return true
        }
        return (block, total)
    }

    /// Calls `body` with each non-empty NAL payload and its first byte. Start
    /// codes are consumed; trailing zero padding is trimmed, matching `split`.
    /// Return false from the body to end the scan early.
    private static func forEachNAL(
        _ data: Data,
        _ body: (UnsafeRawPointer, Int, UInt8) -> Bool
    ) {
        data.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            guard let base = bytes.baseAddress else { return }
            func emit(start: Int, end: Int) -> Bool {
                var end = end
                while end > start, bytes[end - 1] == 0 { end -= 1 }
                guard end > start else { return true }
                return body(UnsafeRawPointer(base.advanced(by: start)), end - start, bytes[start])
            }

            var start: Int?
            var index = 0
            while index + 3 <= bytes.count {
                let length: Int
                if index + 4 <= bytes.count, bytes[index] == 0, bytes[index + 1] == 0,
                   bytes[index + 2] == 0, bytes[index + 3] == 1 {
                    length = 4
                } else if bytes[index] == 0, bytes[index + 1] == 0, bytes[index + 2] == 1 {
                    length = 3
                } else {
                    index += 1
                    continue
                }
                if let start, !emit(start: start, end: index) { return }
                start = index + length
                index += length
            }
            if let start { _ = emit(start: start, end: bytes.count) }
        }
    }
}
