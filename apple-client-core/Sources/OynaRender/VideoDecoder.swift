import CoreMedia
import CoreVideo
import Foundation
import OynaStreamCore
import VideoToolbox

public enum VideoDecoderError: Error, Equatable {
    /// A keyframe arrived without the parameter sets the format needs.
    case noParameterSets
    case formatDescription(OSStatus)
    case sessionCreation(OSStatus)
    case blockBuffer
    case sampleBuffer(OSStatus)
    case decode(OSStatus)
    case noPicture(OSStatus)
}

/// A `VTDecompressionSession` that hands back the decoder's own IOSurface.
///
/// The point of this type over the `CGImage` path in `ViewerRenderer` is that
/// nothing is copied: the pixel buffer is IOSurface-backed and Metal-compatible,
/// so the presenter can wrap it as a texture and draw it directly.
public final class VideoDecoder {
    public let codec: VideoCodec
    /// The matrix the stream declares, read from the format description. BT.601
    /// until a keyframe tells us otherwise.
    public private(set) var colourMatrix: ColourMatrix = .bt601

    private var format: CMVideoFormatDescription?
    private var session: VTDecompressionSession?
    /// The parameter sets `format` was built from, so a keyframe that carries
    /// different ones (a resolution or profile change) rebuilds the session.
    private var parameterSets: [Data] = []

    public init(codec: VideoCodec) {
        self.codec = codec
    }

    deinit {
        invalidate()
    }

    public func invalidate() {
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
        session = nil
        format = nil
        parameterSets = []
    }

    /// Decodes one access unit and returns the picture.
    ///
    /// Synchronous: it waits for VideoToolbox's asynchronous frame so the caller
    /// gets the picture that belongs to this access unit. The session is created
    /// with `RealTime` set, so the decoder is still free to drop internally when
    /// it falls behind — it just does so before returning rather than later.
    public func decode(_ unit: VideoAccessUnit) throws -> CVPixelBuffer {
        if unit.isKeyframe {
            try refreshFormat(from: unit.data)
        }
        guard let format, let session else {
            throw VideoDecoderError.noParameterSets
        }

        let blockBuffer: CMBlockBuffer
        let encodedSize: Int
        do {
            (blockBuffer, encodedSize) = try AnnexB.makeAVCCBlockBuffer(unit.data, codec: codec)
        } catch {
            throw VideoDecoderError.blockBuffer
        }

        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: Int64(unit.ptsMicroseconds), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = encodedSize
        var sampleBuffer: CMSampleBuffer?
        let createStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: format,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard createStatus == noErr, let sampleBuffer else {
            throw VideoDecoderError.sampleBuffer(createStatus)
        }

        let output = DecodeOutput()
        let decodeStatus = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: sampleBuffer,
            flags: [],
            infoFlagsOut: nil
        ) { status, _, imageBuffer, _, _ in
            output.status = status
            output.image = imageBuffer
        }
        guard decodeStatus == noErr else {
            throw VideoDecoderError.decode(decodeStatus)
        }
        VTDecompressionSessionWaitForAsynchronousFrames(session)
        guard output.status == noErr, let image = output.image else {
            throw VideoDecoderError.noPicture(output.status)
        }
        return image
    }

    /// Rebuilds the format and session when a keyframe's parameter sets differ
    /// from the ones in use. A keyframe that repeats the same sets is free.
    private func refreshFormat(from data: Data) throws {
        let nals = AnnexB.split(data)
        let sets = codec.parameterSetTypes.compactMap { type in
            nals.first { $0.first.map(codec.nalType) == type }
        }
        guard sets.count == codec.parameterSetTypes.count else {
            throw VideoDecoderError.noParameterSets
        }
        // Also without a session: one that couldn't be made is tried again.
        if format != nil, session != nil, sets == parameterSets {
            return
        }
        let description = try makeFormat(from: sets)
        format = description
        parameterSets = sets
        let dimensions = CMVideoFormatDescriptionGetDimensions(description)
        colourMatrix = ColourMatrix(
            matrixCFString: CMFormatDescriptionGetExtension(
                description,
                extensionKey: kCMFormatDescriptionExtension_YCbCrMatrix
            ) as? String,
            width: Int(dimensions.width),
            height: Int(dimensions.height)
        )
        try makeSession(description)
    }

    private func makeFormat(from sets: [Data]) throws -> CMVideoFormatDescription {
        var allocations: [UnsafeMutablePointer<UInt8>] = []
        defer { for pointer in allocations { pointer.deallocate() } }
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        for set in sets {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: set.count)
            set.copyBytes(to: pointer, count: set.count)
            allocations.append(pointer)
            pointers.append(UnsafePointer(pointer))
            sizes.append(set.count)
        }

        var description: CMVideoFormatDescription?
        let status: OSStatus = pointers.withUnsafeBufferPointer { pointerBuffer -> OSStatus in
            sizes.withUnsafeBufferPointer { sizeBuffer -> OSStatus in
                switch codec {
                case .hevc:
                    return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: sets.count,
                        parameterSetPointers: pointerBuffer.baseAddress!,
                        parameterSetSizes: sizeBuffer.baseAddress!,
                        nalUnitHeaderLength: 4,
                        extensions: nil,
                        formatDescriptionOut: &description
                    )
                case .h264:
                    return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: sets.count,
                        parameterSetPointers: pointerBuffer.baseAddress!,
                        parameterSetSizes: sizeBuffer.baseAddress!,
                        nalUnitHeaderLength: 4,
                        formatDescriptionOut: &description
                    )
                case .av1:
                    // AV1 carries its sequence header in the bitstream, not in
                    // parameter sets; it needs a different format builder.
                    // `paramErr` is a macOS-only constant.
                    return OSStatus(-50)
                }
            }
        }
        guard status == noErr, let description else {
            throw VideoDecoderError.formatDescription(status)
        }
        return description
    }

    private func makeSession(_ format: CMVideoFormatDescription) throws {
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
        session = nil

        // `420v` is what the shader's matrix expects, and the IOSurface and
        // Metal keys are what make the result usable as a texture without a
        // copy. Without them VideoToolbox may hand back a plain CVPixelBuffer.
        let attributes: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String:
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey as String: [String: Any](),
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]

        var created: VTDecompressionSession?
        let status = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: format,
            decoderSpecification: nil,
            imageBufferAttributes: attributes as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &created
        )
        guard status == noErr, let created else {
            throw VideoDecoderError.sessionCreation(status)
        }
        // Real time: a viewer would rather lose a frame than fall behind. The
        // property is advisory and the session still decodes everything it is
        // given when it can keep up.
        VTSessionSetProperty(
            created,
            key: kVTDecompressionPropertyKey_RealTime,
            value: kCFBooleanTrue
        )
        session = created
    }
}

/// Carries one decode result out of VideoToolbox's output block.
private final class DecodeOutput: @unchecked Sendable {
    var status: OSStatus = noErr
    var image: CVImageBuffer?
}
