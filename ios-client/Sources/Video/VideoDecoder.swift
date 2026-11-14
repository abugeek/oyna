import CoreMedia
import CoreVideo
import Foundation
import OynaRender
import OynaStreamCore
import Synchronization
import VideoToolbox

/// Kept inside StreamEngine's actor. Decode completes synchronously on that
/// actor, so no decoder backlog or mutable decoder state crosses actors.
final class VideoDecoder {
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var parameterSets: [Data] = []
    private var av1SequenceHeader: Data?
    private let stream: StreamDescription
    /// The YUV→RGB matrix the stream declares, read from the format
    /// description. BT.601 until a keyframe says otherwise.
    private(set) var colourMatrix: ColourMatrix = .bt601
    private var gate = KeyframeGate()
    /// Delta frames skipped while waiting for an IDR.
    var skippedFrames: Int { gate.skipped }

    /// Called once, about a second into a session, with the rate this decoder
    /// actually sustained (plan 08 M6).
    ///
    /// A decoder's advertised frame rate is a capability range, not a
    /// measurement. The caller records this so the policy never asks for frames
    /// the decoder cannot keep up with.
    var onWarmUp: ((VideoCodec, Int, Int, Int) -> Void)?

    /// The warm-up's first frame, or `nil` before it starts.
    private var warmUpStart: ContinuousClock.Instant?
    /// Frames decoded since the warm-up started.
    private var warmUpFrames = 0
    /// Whether the warm-up has already been reported for this session.
    private var warmUpDone = false

    init(stream: StreamDescription) { self.stream = stream }

    deinit { if let session { VTDecompressionSessionInvalidate(session) } }

    func reset() {
        if let session { VTDecompressionSessionInvalidate(session) }
        session = nil; format = nil; parameterSets = []; av1SequenceHeader = nil
        gate.awaitKeyframe()
    }

    /// After a lost frame: keep the session and parameter sets, and skip
    /// delta frames until the next IDR. Use `reset()` only for decode errors.
    func awaitKeyframe() { gate.awaitKeyframe() }

    func decode(_ frame: VideoAccessUnit) throws -> DecodedImage? {
        if stream.codec == .av1 {
            return try decodeAv1(frame)
        }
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
        let (block, encodedSize) = try AnnexB.makeAVCCBlockBuffer(frame.data, codec: stream.codec)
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
        return try decodeSample(session: session, sample: sample)
    }

    /// AV1 samples are low-overhead OBU temporal units. VideoToolbox wants the
    /// OBUs as-is (no Annex-B start codes and no AVCC length prefixes), and the
    /// first keyframe carries the sequence header used for the `av1C` record.
    private func decodeAv1(_ frame: VideoAccessUnit) throws -> DecodedImage? {
        if frame.isKeyframe {
            let header = Av1.sequenceHeader(frame.data)
            if format == nil || (header != nil && header != av1SequenceHeader) {
                try configureAv1(frame.data, sequenceHeader: header)
            }
        }
        guard let session, let format, gate.admit(isKeyframe: frame.isKeyframe) else { return nil }
        let encoded = Av1.sampleData(frame.data)
        let block = try makeRawBlockBuffer(encoded)
        var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: Int32(stream.fps)),
            presentationTimeStamp: CMTime(value: Int64(frame.ptsMicroseconds), timescale: 1_000_000),
            decodeTimeStamp: .invalid)
        var size = encoded.count
        var sample: CMSampleBuffer?
        try check(CMSampleBufferCreateReady(allocator: kCFAllocatorDefault, dataBuffer: block,
            formatDescription: format, sampleCount: 1, sampleTimingEntryCount: 1,
            sampleTimingArray: &timing, sampleSizeEntryCount: 1, sampleSizeArray: &size,
            sampleBufferOut: &sample), "Create AV1 sample")
        guard let sample else { throw ClientError.message("Missing encoded AV1 sample.") }
        return try decodeSample(session: session, sample: sample)
    }

    private func decodeSample(session: VTDecompressionSession, sample: CMSampleBuffer) throws -> DecodedImage? {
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
        measureWarmUp()
        return result.1
    }

    /// Counts frames for the first second of a session, then reports the rate.
    ///
    /// The first frame starts the clock rather than the session: a decoder that
    /// waited two seconds for a keyframe did not spend them decoding, and
    /// counting them would report a rate a third of the truth.
    private func measureWarmUp() {
        guard !warmUpDone else { return }
        let now = ContinuousClock.now
        guard let start = warmUpStart else {
            warmUpStart = now
            return
        }
        warmUpFrames += 1
        let elapsed = now - start
        let milliseconds = UInt64(elapsed.components.seconds) * 1_000
            + UInt64(elapsed.components.attoseconds / 1_000_000_000_000_000)
        guard milliseconds >= Self.warmUpMilliseconds else { return }
        warmUpDone = true
        guard let fps = decodeWarmUpFps(frames: UInt32(warmUpFrames), elapsedMs: milliseconds) else {
            return
        }
        onWarmUp?(stream.codec, Int(stream.width), Int(stream.height), Int(fps))
    }

    /// How long the warm-up counts frames for.
    ///
    /// A second is long enough to average out a keyframe and short enough that a
    /// person does not notice the measurement happening.
    private static let warmUpMilliseconds: UInt64 = 1_000


    private func configureAv1(_ keyframe: Data, sequenceHeader: Data?) throws {
        guard let sequenceHeader,
              let record = Av1.codecConfigurationRecord(sequenceHeaderObu: sequenceHeader)
        else {
            throw ClientError.message("AV1 keyframe did not contain a usable sequence header.")
        }
        let atoms: [CFString: Any] = ["av1C" as CFString: record]
        let extensions: [CFString: Any] = [
            kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: atoms,
        ]
        var newFormat: CMVideoFormatDescription?
        let formatStatus = CMVideoFormatDescriptionCreate(allocator: kCFAllocatorDefault,
            codecType: stream.codec.codecType, width: Int32(stream.width), height: Int32(stream.height),
            extensions: extensions as CFDictionary, formatDescriptionOut: &newFormat)
        try check(formatStatus, "Create AV1 format description")
        guard let newFormat else { throw ClientError.message("Missing AV1 video format.") }
        if let session { VTDecompressionSessionInvalidate(session) }
        session = nil
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: Any],
            // The presenter wraps this buffer as a Metal texture; without the
            // key VideoToolbox may hand back a buffer Metal cannot see.
            kCVPixelBufferMetalCompatibilityKey: true
        ]
        let decoderSpecification: [CFString: Any] = [
            kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true,
            kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: atoms,
        ]
        try check(VTDecompressionSessionCreate(allocator: kCFAllocatorDefault,
            formatDescription: newFormat, decoderSpecification: decoderSpecification as CFDictionary,
            imageBufferAttributes: attributes as CFDictionary, outputCallback: nil,
            decompressionSessionOut: &session), "Create VideoToolbox AV1 decoder")
        if let session {
            VTSessionSetProperty(session, key: kVTDecompressionPropertyKey_RealTime,
                                 value: kCFBooleanTrue)
        }
        format = newFormat
        parameterSets = []
        av1SequenceHeader = sequenceHeader
        gate.awaitKeyframe()
    }

    private func makeRawBlockBuffer(_ data: Data) throws -> CMBlockBuffer {
        guard !data.isEmpty else { throw AnnexBError.emptyAccessUnit }
        var block: CMBlockBuffer?
        let status = CMBlockBufferCreateWithMemoryBlock(allocator: kCFAllocatorDefault,
            memoryBlock: nil, blockLength: data.count, blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil, offsetToData: 0, dataLength: data.count,
            flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block)
        guard status == kCMBlockBufferNoErr, let block else {
            throw AnnexBError.blockBufferCreation(status)
        }
        var lengthAtOffset = 0
        var totalLength = 0
        var pointer: UnsafeMutablePointer<Int8>?
        let pointerStatus = CMBlockBufferGetDataPointer(block, atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset, totalLengthOut: &totalLength,
            dataPointerOut: &pointer)
        guard pointerStatus == kCMBlockBufferNoErr, let pointer else {
            throw AnnexBError.blockBufferPointer(pointerStatus)
        }
        data.copyBytes(to: UnsafeMutableRawPointer(pointer).assumingMemoryBound(to: UInt8.self),
                       count: data.count)
        return block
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
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: Any],
            // The presenter wraps this buffer as a Metal texture; without the
            // key VideoToolbox may hand back a buffer Metal cannot see.
            kCVPixelBufferMetalCompatibilityKey: true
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
        let dimensions = CMVideoFormatDescriptionGetDimensions(newFormat)
        colourMatrix = ColourMatrix(
            matrixCFString: CMFormatDescriptionGetExtension(
                newFormat,
                extensionKey: kCMFormatDescriptionExtension_YCbCrMatrix
            ) as? String,
            width: Int(dimensions.width),
            height: Int(dimensions.height)
        )
        gate.awaitKeyframe()
    }

    private func check(_ status: OSStatus, _ operation: String) throws {
        guard status == noErr else { throw ClientError.video(operation, status) }
    }
}
