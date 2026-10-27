import CoreMedia
import Foundation
import Testing
@testable import OrchardStreamCore

/// A chained `CMBlockBuffer` and the memory it borrows, released in that order.
///
/// CoreMedia does not own memory appended with a null block allocator, so the
/// fixture must outlive the buffer. Releasing the stored memory first would
/// leave the buffer pointing at freed bytes, which CoreMedia aborts on.
private final class ChainedBlock {
    private var block: CMBlockBuffer?
    private var allocations: [UnsafeMutableRawPointer] = []

    var buffer: CMBlockBuffer {
        guard let block else { preconditionFailure("chained block fixture was released") }
        return block
    }

    /// `parts` become separate memory blocks, each at the start of a padded
    /// allocation so no two runs are adjacent (which would look contiguous).
    init(parts: [[UInt8]]) throws {
        var chain: CMBlockBuffer?
        let create = CMBlockBufferCreateEmpty(allocator: kCFAllocatorDefault, capacity: UInt32(parts.count),
                                              flags: 0, blockBufferOut: &chain)
        guard create == kCMBlockBufferNoErr, let chain else {
            throw BlockBufferError.getDataPointer(create)
        }
        for part in parts {
            let memory = UnsafeMutableRawPointer.allocate(byteCount: 4096, alignment: 16)
            memory.initializeMemory(as: UInt8.self, repeating: 0, count: 4096)
            part.withUnsafeBytes { source in
                guard let base = source.baseAddress else { return }
                memory.advanced(by: 1024).copyMemory(from: base, byteCount: part.count)
            }
            allocations.append(memory)
            let append = CMBlockBufferAppendMemoryBlock(chain, memoryBlock: memory.advanced(by: 1024),
                                                        length: part.count, blockAllocator: kCFAllocatorNull,
                                                        customBlockSource: nil, offsetToData: 0,
                                                        dataLength: part.count, flags: 0)
            guard append == kCMBlockBufferNoErr else {
                throw BlockBufferError.appendMemoryBlock(append)
            }
        }
        block = chain
    }

    deinit {
        // Release the buffer before the memory it borrows.
        block = nil
        allocations.forEach { $0.deallocate() }
    }
}

@Test func chainedBlockBufferIsReadAsOneRange() throws {
    let first: [UInt8] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
    let second: [UInt8] = [11, 12, 13, 14, 15, 16, 17, 18, 19, 20]
    let chain = try ChainedBlock(parts: [first, second])

    // The raw API reports a short contiguous run; reading totalLength from it
    // is the over-read this type exists to prevent.
    var lengthAtOffset = 0
    var totalLength = 0
    var pointer: UnsafeMutablePointer<Int8>?
    #expect(CMBlockBufferGetDataPointer(chain.buffer, atOffset: 0, lengthAtOffsetOut: &lengthAtOffset,
                                        totalLengthOut: &totalLength, dataPointerOut: &pointer) == kCMBlockBufferNoErr)
    #expect(totalLength == 20)
    #expect(lengthAtOffset < totalLength)
    #expect(CMBlockBufferIsRangeContiguous(chain.buffer, atOffset: 0, length: 20) == false)

    let view = try BlockBufferBytes(block: chain.buffer)
    #expect(view.isContiguous == false)
    #expect(view.count == 20)
    #expect(Array(UnsafeRawBufferPointer(start: view.bytes, count: view.count)) == first + second)
}

@Test func contiguousBlockBufferIsBorrowed() throws {
    let (block, size) = try AnnexB.makeAVCCBlockBuffer(
        Data([0, 0, 0, 1, 0x67, 0x00, 0, 0, 1, 0x65, 0x01, 0x02]), codec: .h264)
    #expect(size == 7)
    let view = try BlockBufferBytes(block: block)
    #expect(view.isContiguous)
    #expect(view.count == size)
    #expect(Array(UnsafeRawBufferPointer(start: view.bytes, count: view.count)) == [0, 0, 0, 3, 0x65, 0x01, 0x02])
}

@Test func avccUnitsSplitAcrossABlockBoundary() throws {
    // Two length-prefixed NAL units; the second prefix straddles the boundary
    // between the two memory blocks.
    let accessUnit: [UInt8] = [0, 0, 0, 3, 0x65, 0x01, 0x02, 0, 0, 0, 2, 0x41, 0xAA]
    let chain = try ChainedBlock(parts: [Array(accessUnit[0..<10]), Array(accessUnit[10...])])

    let view = try BlockBufferBytes(block: chain.buffer)
    let units = AVCC.nalUnits(in: view.bytes, count: view.count, lengthSize: 4)
    #expect(units == [AVCC.NALUnit(offset: 4, length: 3), AVCC.NALUnit(offset: 11, length: 2)])
    #expect(Array(UnsafeRawBufferPointer(start: view.bytes + units[1].offset, count: units[1].length)) == [0x41, 0xAA])
}

@Test func avccRejectsTruncatedPrefixesAndLengthsPastTheEnd() {
    func units(_ bytes: [UInt8], lengthSize: Int = 4) -> [AVCC.NALUnit] {
        bytes.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return [] }
            return AVCC.nalUnits(in: base, count: raw.count, lengthSize: lengthSize)
        }
    }
    #expect(units([]).isEmpty)
    #expect(units([0, 0, 0]).isEmpty)                    // truncated prefix
    #expect(units([0, 0, 0, 0, 0x65]).isEmpty)           // zero-length unit
    #expect(units([0, 0, 0, 5, 0x65, 0x66]).isEmpty)     // length past the end
    #expect(units([0, 0, 0, 2, 0x65, 0x66, 0, 0, 0, 9]).map(\.offset) == [4])
    #expect(units([2, 0x65, 0x66, 0], lengthSize: 1).map(\.length) == [2])
    // An out-of-range header length is clamped, never used as an index.
    #expect(units([0, 0, 0, 1, 0x65], lengthSize: 9).map(\.offset) == [4])
}
