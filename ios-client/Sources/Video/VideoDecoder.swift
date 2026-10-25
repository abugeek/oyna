import CoreMedia
import CoreVideo
import Foundation
import OrchardStreamCore
import Synchronization
import VideoToolbox

/// Kept inside StreamEngine's actor. Decode completes synchronously on that
/// actor, so no decoder backlog or mutable decoder state crosses actors.
final class VideoDecoder {
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var parameterSets: [Data] = []
    private let stream: StreamDescription
    private var gate = KeyframeGate()
    /// Delta frames skipped while waiting for an IDR.
    var skippedFrames: Int { gate.skipped }

    init(stream: StreamDescription) { self.stream = stream }

    deinit { if let session { VTDecompressionSessionInvalidate(session) } }

    func reset() {
        if let session { VTDecompressionSessionInvalidate(session) }
        session = nil; format = nil; parameterSets = []; gate.awaitKeyframe()
    }

    /// After a lost frame: keep the session and parameter sets, and skip
    /// delta frames until the next IDR. Use `reset()` only for decode errors.
    func awaitKeyframe() { gate.awaitKeyframe() }

    func decode(_ frame: VideoAccessUnit) throws -> DecodedImage? {
        let nals = AnnexB.split(frame.data)
        guard !nals.isEmpty else { throw WireError.malformed("empty Annex-B access unit") }
        if frame.isKeyframe {
            let sets = stream.codec.parameterSetTypes.compactMap { type in
                nals.first { $0.first.map(stream.codec.nalType) == type }
            }
            if sets.count == stream.codec.parameterSetTypes.count, sets != parameterSets {
                try configure(parameterSets: sets)
            }
        }
        guard let session, let format, gate.admit(isKeyframe: frame.isKeyframe) else { return nil }
        let (block, encodedSize) = try makeEncodedBlockBuffer(frame.data)
        var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: Int32(stream.fps)),
            presentationTimeStamp: CMTime(value: Int64(frame.ptsMicroseconds), timescale: 1_000_000),
            decodeTimeStamp: .invalid)
        var size = encodedSize
        var sample: CMSampleBuffer?
        try check(CMSampleBufferCreateReady(allocator: kCFAllocatorDefault, dataBuffer: block,
            formatDescription: format, sampleCount: 1, sampleTimingEntryCount: 1,
            sampleTimingArray: &timing, sampleSizeEntryCount: 1, sampleSizeArray: &size,
            sampleBufferOut: &sample), "Create encoded sample")
        guard let sample else { throw ClientError.message("Missing encoded sample.") }
        // With both decode flags clear, Apple guarantees the output callback has
        // completed before this call returns. Mutex also makes that contract
        // explicit to Swift's Sendable checking without an unsafe conformance.
        let output = Mutex<(OSStatus, DecodedImage?)>((noErr, nil))
        let status = VTDecompressionSessionDecodeFrame(session, sampleBuffer: sample, flags: [], infoFlagsOut: nil) {
            status, _, image, _, _ in
            let readOnly = image.map { DecodedImage(buffer: $0) }
            output.withLock { $0 = (status, readOnly) }
        }
        try check(status, "Decode frame")
        let result = output.withLock { $0 }
        try check(result.0, "Decode output")
        gate.decoded()
        return result.1
    }

    /// Converts Annex-B directly into the CMBlockBuffer that VideoToolbox
    /// consumes. The old path split into `[Data]`, built a length-prefixed
    /// `Data`, then copied that into the block buffer: three copies per access
    /// unit. This parses the source bytes in place and copies once.
    private func makeEncodedBlockBuffer(_ data: Data) throws -> (CMBlockBuffer, Int) {
        let codec = stream.codec
        var total = 0
        forEachNAL(data) { _, length, byte in
            if !codec.parameterSetTypes.contains(codec.nalType(byte)) {
                total += 4 + length
            }
        }
        guard total > 0 else { throw WireError.malformed("access unit has no frame NAL") }

        var block: CMBlockBuffer?
        try check(CMBlockBufferCreateWithMemoryBlock(allocator: kCFAllocatorDefault, memoryBlock: nil,
            blockLength: total, blockAllocator: kCFAllocatorDefault, customBlockSource: nil,
            offsetToData: 0, dataLength: total, flags: 0, blockBufferOut: &block),
            "Allocate encoded frame")
        guard let block else { throw ClientError.message("Missing encoded frame buffer.") }

        var lengthAtOffset = 0
        var totalLength = 0
        var rawPointer: UnsafeMutablePointer<Int8>?
        try check(CMBlockBufferGetDataPointer(block, atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset, totalLengthOut: &totalLength,
            dataPointerOut: &rawPointer), "Open encoded frame buffer")
        guard let rawPointer else { throw ClientError.message("Missing encoded frame storage.") }
        let destination = UnsafeMutableRawPointer(rawPointer)
        var offset = 0
        forEachNAL(data) { pointer, length, byte in
            if codec.parameterSetTypes.contains(codec.nalType(byte)) { return }
            var bigEndianLength = UInt32(length).bigEndian
            withUnsafeBytes(of: &bigEndianLength) { bytes in
                destination.advanced(by: offset).copyMemory(from: bytes.baseAddress!, byteCount: 4)
            }
            destination.advanced(by: offset + 4).copyMemory(from: pointer, byteCount: length)
            offset += 4 + length
        }
        return (block, total)
    }

    /// Calls `body` with each non-empty NAL payload and its first byte. Start
    /// codes are consumed; trailing zero padding is trimmed, matching AnnexB.
    private func forEachNAL(_ data: Data, _ body: (UnsafeRawPointer, Int, UInt8) -> Void) {
        data.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            guard let base = bytes.baseAddress else { return }
            func emit(start: Int, end: Int) {
                var end = end
                while end > start, bytes[end - 1] == 0 { end -= 1 }
                guard end > start else { return }
                body(UnsafeRawPointer(base.advanced(by: start)), end - start, bytes[start])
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
                if let start { emit(start: start, end: index) }
                start = index + length
                index += length
            }
            if let start { emit(start: start, end: bytes.count) }
        }
    }

    private func configure(parameterSets sets: [Data]) throws {
        var allocations: [UnsafeMutablePointer<UInt8>] = []
        defer { allocations.forEach { $0.deallocate() } }
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        for set in sets {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: set.count)
            set.copyBytes(to: pointer, count: set.count)
            allocations.append(pointer)
            pointers.append(UnsafePointer(pointer))
            sizes.append(set.count)
        }
        var newFormat: CMVideoFormatDescription?
        let status = pointers.withUnsafeBufferPointer { pointerBuffer in
            sizes.withUnsafeBufferPointer { sizeBuffer in
                guard let pointers = pointerBuffer.baseAddress, let sizes = sizeBuffer.baseAddress else { return OSStatus(-1) }
                if stream.codec == .hevc {
                    return CMVideoFormatDescriptionCreateFromHEVCParameterSets(allocator: kCFAllocatorDefault,
                        parameterSetCount: sets.count, parameterSetPointers: pointers, parameterSetSizes: sizes,
                        nalUnitHeaderLength: 4, extensions: nil, formatDescriptionOut: &newFormat)
                }
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(allocator: kCFAllocatorDefault,
                    parameterSetCount: sets.count, parameterSetPointers: pointers, parameterSetSizes: sizes,
                    nalUnitHeaderLength: 4, formatDescriptionOut: &newFormat)
            }
        }
        try check(status, "Read codec parameter sets")
        guard let newFormat else { throw ClientError.message("Missing video format.") }
        if let session { VTDecompressionSessionInvalidate(session) }
        session = nil
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: Any]
        ]
        let decoderSpecification: [CFString: Any] = [
            kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true
        ]
        try check(VTDecompressionSessionCreate(allocator: kCFAllocatorDefault,
            formatDescription: newFormat, decoderSpecification: decoderSpecification as CFDictionary,
            imageBufferAttributes: attributes as CFDictionary, outputCallback: nil,
            decompressionSessionOut: &session), "Create VideoToolbox decoder")
        if let session {
            // Real-time decode: do not trade latency for a deeper lookahead.
            VTSessionSetProperty(session, key: kVTDecompressionPropertyKey_RealTime,
                                 value: kCFBooleanTrue)
        }
        format = newFormat
        parameterSets = sets
        gate.awaitKeyframe()
    }

    private func check(_ status: OSStatus, _ operation: String) throws {
        guard status == noErr else { throw ClientError.video(operation, status) }
    }
}
