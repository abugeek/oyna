import CoreMedia
import Foundation
import Testing
@testable import OrchardStreamCore

/// Owns the memory blocks a chained `CMBlockBuffer` borrows, so they outlive
/// the buffer inside one test.
private final class BlockStorage {
    private var pointers: [UnsafeMutableRawPointer] = []

    /// A block of `count` bytes at `offset` inside a fresh, generously padded
    /// allocation, so two blocks are never adjacent in memory.
    func block(_ bytes: [UInt8], count: Int = 4096, offset: Int = 1024) -> UnsafeMutableRawPointer {
        let pointer = UnsafeMutableRawPointer.allocate(byteCount: count, alignment: 16)
        pointer.initializeMemory(as: UInt8.self, repeating: 0, count: count)
        bytes.withUnsafeBytes { source in
            pointer.advanced(by: offset).copyMemory(from: source.baseAddress!, byteCount: bytes.count)
        }
        pointers.append(pointer)
        return pointer.advanced(by: offset)
    }

    deinit { pointers.forEach { $0.deallocate() } }
}

/// A two-block chain, like the non-contiguous buffers VideoToolbox produces
/// for a large frame: `CMBlockBufferGetDataPointer` reports only the first run.
private func makeChainedBlock(parts: [[UInt8]]) throws -> (CMBlockBuffer, BlockStorage) {
    let storage = BlockStorage()
    var block: CMBlockBuffer?
    let create = CMBlockBufferCreateEmpty(allocator: kCFAllocatorDefault, capacity: UInt32(parts.count),
                                          flags: 0, blockBufferOut: &block)
    #expect(create == kCMBlockBufferNoErr)
    let buffer = try #require(block)
    for part in parts {
        let memory = storage.block(part)
        // A nil block allocator means "do not take ownership": the storage
        // above keeps the bytes alive for the whole test.
        let append = CMBlockBufferAppendMemoryBlock(buffer, memoryBlock: memory, length: part.count,
                                                    blockAllocator: nil, customBlockSource: nil,
                                                    offsetToData: 0, dataLength: part.count, flags: 0)
        #expect(append == kCMBlockBufferNoErr)
    }
    return (buffer, storage)
}

@Test func chainedBlockBufferIsReadAsOneRange() throws {
    let first: [UInt8] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
    let second: [UInt8] = [11, 12, 13, 14, 15, 16, 17, 18, 19, 20]
    let (block, storage) = try makeChainedBlock(parts: [first, second])
    defer { withExtendedLifetime(storage) {} }

    // The raw API reports a short contiguous run; reading totalLength from it
    // is the over-read this type exists to prevent.
    var lengthAtOffset = 0
    var totalLength = 0
    var pointer: UnsafeMutablePointer<Int8>?
    #expect(CMBlockBufferGetDataPointer(block, atOffset: 0, lengthAtOffsetOut: &lengthAtOffset,
                                        totalLengthOut: &totalLength, dataPointerOut: &pointer) == kCMBlockBufferNoErr)
    #expect(totalLength == 20)
    #expect(lengthAtOffset < totalLength)

    let view = try BlockBufferBytes(block: block)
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
    let (block, storage) = try makeChainedBlock(parts: [Array(accessUnit[0..<10]), Array(accessUnit[10...])])
    defer { withExtendedLifetime(storage) {} }

    let view = try BlockBufferBytes(block: block)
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
