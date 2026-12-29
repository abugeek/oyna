import CoreMedia
import ImageIO
import VideoToolbox

/// One viewer's H.264 or HEVC stream, set up as on the Mac: every picture is
/// useful at once and the bitrate has a ceiling.
final class PictureEncoder: @unchecked Sendable {
    let hevc: Bool
    let width: Int
    let height: Int
    private let session: VTCompressionSession
    private var bitrate = 0
    private var fps = 0

    init?(hevc: Bool, width: Int, height: Int, bitrate: Int, fps: Int) {
        self.bitrate = bitrate
        self.fps = fps
        self.hevc = hevc
        self.width = width
        self.height = height
        let lowLatency = [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary
        for specification in [lowLatency, nil] {
            var created: VTCompressionSession?
            let status = VTCompressionSessionCreate(
                allocator: nil, width: Int32(width), height: Int32(height),
                codecType: hevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264,
                encoderSpecification: specification, imageBufferAttributes: nil, compressedDataAllocator: nil,
                outputCallback: nil, refcon: nil, compressionSessionOut: &created)
            guard status == noErr, let created else { continue }
            Self.set(created, kVTCompressionPropertyKey_RealTime, true as CFBoolean)
            Self.set(created, kVTCompressionPropertyKey_AllowFrameReordering, false as CFBoolean)
            Self.set(created, kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, true as CFBoolean)
            Self.set(created, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, 10 as CFNumber)
            Self.set(created, kVTCompressionPropertyKey_ProfileLevel,
                     hevc ? kVTProfileLevel_HEVC_Main_AutoLevel : kVTProfileLevel_H264_High_AutoLevel)
            Self.set(created, kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2)
            Self.set(created, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2)
            Self.set(created, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2)
            Self.setRate(created, fps: fps)
            Self.setBitrate(created, bitrate: bitrate)
            guard VTCompressionSessionPrepareToEncodeFrames(created) == noErr else {
                VTCompressionSessionInvalidate(created)
                continue
            }
            session = created
            return
        }
        return nil
    }

    deinit { VTCompressionSessionInvalidate(session) }

    private static func set(_ session: VTCompressionSession, _ key: CFString, _ value: CFTypeRef) {
        // An older chip may not know every one, and works without.
        VTSessionSetProperty(session, key: key, value: value)
    }

    func tune(bitrate: Int, fps: Int) {
        if fps != self.fps {
            self.fps = fps
            Self.setRate(session, fps: fps)
        }
        if bitrate != self.bitrate {
            self.bitrate = bitrate
            Self.setBitrate(session, bitrate: bitrate)
        }
    }

    private static func setRate(_ session: VTCompressionSession, fps: Int) {
        set(session, kVTCompressionPropertyKey_ExpectedFrameRate, fps as CFNumber)
        set(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, fps * 10 as CFNumber)
    }

    private static func setBitrate(_ session: VTCompressionSession, bitrate: Int) {
        set(session, kVTCompressionPropertyKey_AverageBitRate, bitrate as CFNumber)
        // At most one and a half times that in any second.
        set(session, kVTCompressionPropertyKey_DataRateLimits, [bitrate / 8 * 3 / 2, 1] as CFArray)
    }

    /// `done` gets the picture as Annex-B on the encoder's own thread, or nil
    /// when there is none. A picture of another size is scaled to this one's.
    func encode(_ picture: CVPixelBuffer, takenUs: UInt64, keyframe: Bool,
                done: @escaping @Sendable (_ data: Data?, _ keyframe: Bool) -> Void) {
        let options = keyframe ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        let status = VTCompressionSessionEncodeFrame(
            session, imageBuffer: picture, presentationTimeStamp: CMTime(value: Int64(takenUs), timescale: 1_000_000),
            duration: .invalid, frameProperties: options, infoFlagsOut: nil
        ) { [hevc] status, _, sample in
            guard status == noErr, let sample else { return done(nil, false) }
            let key = !(CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                .flatMap { ($0 as? [[CFString: Any]])?.first?[kCMSampleAttachmentKey_NotSync] as? Bool } ?? false)
            done(Self.annexB(sample, hevc: hevc, keyframe: key), key)
        }
        if status != noErr { done(nil, false) }
    }

    /// Start codes in place of lengths, with the parameter sets before a keyframe.
    private static func annexB(_ sample: CMSampleBuffer, hevc: Bool, keyframe: Bool) -> Data? {
        guard let block = CMSampleBufferGetDataBuffer(sample) else { return nil }
        let length = CMBlockBufferGetDataLength(block)
        let start = Data([0, 0, 0, 1])
        var out = Data(capacity: length + 256)
        if keyframe, let format = CMSampleBufferGetFormatDescription(sample) {
            for index in 0..<(hevc ? 3 : 2) {
                var bytes: UnsafePointer<UInt8>?
                var size = 0
                let status = hevc
                    ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                        format, parameterSetIndex: index, parameterSetPointerOut: &bytes, parameterSetSizeOut: &size,
                        parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                    : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        format, parameterSetIndex: index, parameterSetPointerOut: &bytes, parameterSetSizeOut: &size,
                        parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                guard status == noErr, let bytes else { return nil }
                out.append(start)
                out.append(bytes, count: size)
            }
        }
        let body = out.count
        out.count += length
        let copied = out.withUnsafeMutableBytes {
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: $0.baseAddress! + body)
        }
        guard copied == noErr else { return nil }
        // Each length is four bytes, as a start code is.
        var at = body
        while at + 4 <= out.count {
            let size = out[at..<at + 4].reduce(0) { $0 << 8 | Int($1) }
            guard size > 0, at + 4 + size <= out.count else { return nil }
            out.replaceSubrange(at..<at + 4, with: start)
            at += 4 + size
        }
        return at == out.count ? out : nil
    }
}

/// Turns the picture upright: iOS always gives it as the phone is held
/// upright, and says separately which way the screen is.
final class PictureTurner {
    private var session: VTPixelRotationSession?
    private var pool: CVPixelBufferPool?
    private var size = (width: 0, height: 0, format: OSType(0))

    func turn(_ picture: CVPixelBuffer, _ way: CGImagePropertyOrientation) -> CVPixelBuffer? {
        let rotation = switch way {
        case .left: kVTRotation_CW90
        case .right: kVTRotation_CCW90
        case .down: kVTRotation_180
        default: kVTRotation_0
        }
        guard rotation != kVTRotation_0 else { return picture }
        if session == nil { VTPixelRotationSessionCreate(nil, &session) }
        guard let session else { return nil }
        VTSessionSetProperty(session, key: kVTPixelRotationPropertyKey_Rotation, value: rotation)

        let (width, height) = (CVPixelBufferGetWidth(picture), CVPixelBufferGetHeight(picture))
        let new = rotation == kVTRotation_180 ? (width, height) : (height, width)
        let format = CVPixelBufferGetPixelFormatType(picture)
        if pool == nil || size != (new.0, new.1, format) {
            size = (new.0, new.1, format)
            pool = nil
            CVPixelBufferPoolCreate(nil, nil, [
                kCVPixelBufferWidthKey: new.0, kCVPixelBufferHeightKey: new.1,
                kCVPixelBufferPixelFormatTypeKey: format, kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: Any],
            ] as CFDictionary, &pool)
        }
        var turned: CVPixelBuffer?
        guard let pool, CVPixelBufferPoolCreatePixelBuffer(nil, pool, &turned) == kCVReturnSuccess, let turned,
              VTPixelRotationSessionRotateImage(session, picture, turned) == noErr else { return nil }
        CVBufferPropagateAttachments(picture, turned)
        return turned
    }
}
