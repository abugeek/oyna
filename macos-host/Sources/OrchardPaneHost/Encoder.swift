import Foundation
import VideoToolbox
import CoreMedia
import CoreVideo

enum HostError: Error, CustomStringConvertible {
    case capture(String)
    case encoder(String)
    case network(String)
    case unsupported(String)

    var description: String {
        switch self {
        case .capture(let message): return "capture: \(message)"
        case .encoder(let message): return "encoder: \(message)"
        case .network(let message): return "network: \(message)"
        case .unsupported(let message): return "unsupported: \(message)"
        }
    }
}

/// Wire codec ids shared with the client (see Protocol.swift / PROTOCOL.md).
enum VideoCodec: UInt8, CaseIterable {
    case h264 = 1
    case hevc = 2

    var label: String {
        switch self {
        case .h264: return "H.264"
        case .hevc: return "HEVC"
        }
    }

    var fileExtension: String {
        switch self {
        case .h264: return "h264"
        case .hevc: return "h265"
        }
    }

    var cmType: CMVideoCodecType {
        switch self {
        case .h264: return kCMVideoCodecType_H264
        case .hevc: return kCMVideoCodecType_HEVC
        }
    }
}

/// How the encoder spends the negotiated bitrate.
///
/// `quality` is the default: it keeps a constant visual quality and uses the
/// negotiated bitrate only as a hard ceiling. ScreenCaptureKit is
/// changed-frames-only, so a static text-heavy desktop costs almost nothing
/// while a busy scene can still spend the full budget. It needs macOS 27's
/// ConstantQualityFactor; older runtimes fall back to VBR automatically.
///
/// `vbr` is the predictable-average mode: a rate target plus a VBV ceiling.
/// It is useful for testing or for links where a steady bitrate matters more
/// than spending bits only where the eye notices them.
enum RateControl: String {
    case vbr
    case quality
}

private func orchardEncoderOutputCallback(
    refcon: UnsafeMutableRawPointer?,
    sourceFrameRefcon: UnsafeMutableRawPointer?,
    status: OSStatus,
    infoFlags: VTEncodeInfoFlags,
    sampleBuffer: CMSampleBuffer?
) {
    guard status == noErr, let sampleBuffer, let refcon else { return }
    Unmanaged<VideoEncoder>.fromOpaque(refcon).takeUnretainedValue().handleEncodedFrame(sampleBuffer)
}

/// Hardware H.264 / HEVC encoder fed directly with the NV12 buffers
/// ScreenCaptureKit produces. Output is Annex-B so it can be handed to
/// WebCodecs without an avcC/hvcC description.
final class VideoEncoder {
    let width: Int
    let height: Int
    let codec: VideoCodec
    let rateControl: RateControl
    let qualityFactor: Double
    var onFrame: ((VideoFrame) -> Void)?

    private let fps: Int
    private var session: VTCompressionSession?
    private let keyframeLock = NSLock()
    private var forceKeyframeFlag = false
    private var basePtsMicros: UInt64?

    private init(codec: VideoCodec,
                 width: Int,
                 height: Int,
                 fps: Int,
                 rateControl: RateControl,
                 qualityFactor: Double) {
        self.codec = codec
        self.width = width
        self.height = height
        self.fps = fps
        self.rateControl = rateControl
        self.qualityFactor = qualityFactor
    }

    static func create(codec: VideoCodec,
                       width: Int,
                       height: Int,
                       fps: Int,
                       bitrateKbps: Int,
                       rateControl: RateControl = .quality,
                       qualityFactor: Double = 0.72) throws -> VideoEncoder {
        let encoder = VideoEncoder(codec: codec,
                                   width: width,
                                   height: height,
                                   fps: fps,
                                   rateControl: rateControl,
                                   qualityFactor: min(0.95, max(0.5, qualityFactor)))
        try encoder.setupSession(bitrateKbps: bitrateKbps)
        return encoder
    }

    private func setupSession(bitrateKbps: Int) throws {
        func makeSession(_ specification: CFDictionary?) -> (OSStatus, VTCompressionSession?) {
            var out: VTCompressionSession?
            let status = VTCompressionSessionCreate(
                allocator: kCFAllocatorDefault,
                width: Int32(width),
                height: Int32(height),
                codecType: codec.cmType,
                encoderSpecification: specification,
                imageBufferAttributes: nil,
                compressedDataAllocator: nil,
                outputCallback: orchardEncoderOutputCallback,
                refcon: Unmanaged.passUnretained(self).toOpaque(),
                compressionSessionOut: &out
            )
            return (status, out)
        }

        // Ask for the hardware encoder and VideoToolbox's low-latency rate
        // control. The latter tells the encoder that every frame is needed
        // immediately, so it does not build a lookahead or reorder queue.
        // Older runtimes may reject the spec; fall back to the default
        // encoder rather than failing the stream.
        let specification: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true,
            kVTVideoEncoderSpecification_EnableLowLatencyRateControl as String: true,
        ]
        var (status, sessionOut) = makeSession(specification as CFDictionary)
        if status != noErr {
            log("low-latency encoder spec unavailable (\(status)); using the default encoder")
            (status, sessionOut) = makeSession(nil)
        }
        guard status == noErr, let session = sessionOut else {
            throw HostError.encoder("VTCompressionSessionCreate(\(codec.label)) failed (\(status))")
        }
        self.session = session

        setProperty(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
        setProperty(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
        // No temporal layers: every frame is useful immediately, which keeps
        // latency down and lets WebCodecs decode each access unit on arrival.
        setProperty(kVTCompressionPropertyKey_AllowTemporalCompression, kCFBooleanFalse)
        // Never hold a frame waiting for a future reference frame.
        setProperty(kVTCompressionPropertyKey_MaxFrameDelayCount, NSNumber(value: 0))
        // Encode at the negotiated frame rate first. Constant-quality mode still
        // decides how many bits each frame gets; this only stops the encoder
        // from sacrificing frame rate to squeeze out the last few percent of
        // compression.
        setProperty(kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, kCFBooleanTrue)
        setProperty(kVTCompressionPropertyKey_ExpectedFrameRate, NSNumber(value: fps))
        // A keyframe is by far the largest packet. TCP already guarantees
        // delivery, so periodic IDRs only create bitrate spikes and visible
        // quality dips. Start with one, then refresh every 10s (or on demand
        // from the client after a reconnect).
        setProperty(kVTCompressionPropertyKey_MaxKeyFrameInterval, NSNumber(value: fps * 10))
        setProperty(kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, NSNumber(value: 10.0))

        switch codec {
        case .h264:
            setProperty(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel)
            setProperty(kVTCompressionPropertyKey_H264EntropyMode, kVTH264EntropyMode_CABAC)
        case .hevc:
            // Main (8-bit 4:2:0) is what ScreenCaptureKit gives us and what
            // Windows hardware decoders support everywhere. It already saves
            // roughly 40% over H.264 High at the same visual quality.
            setProperty(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel)
        }

        applyRateControl(bitrateKbps: bitrateKbps)

        let prepare = VTCompressionSessionPrepareToEncodeFrames(session)
        if prepare != noErr {
            throw HostError.encoder("PrepareToEncodeFrames failed (\(prepare))")
        }
        let qualityDetail = rateControl == .quality ? String(format: " %.2f", qualityFactor) : ""
        log("encoder ready: \(width)x\(height) \(codec.label) @ \(bitrateKbps) kbps, \(fps) fps, \(rateControl.rawValue)\(qualityDetail)")
    }

    @discardableResult
    private func setProperty(_ key: CFString, _ value: CFTypeRef?) -> Bool {
        guard let session else { return false }
        let status = VTSessionSetProperty(session, key: key, value: value)
        if status != noErr {
            log("encoder property \(key) failed (\(status))")
            return false
        }
        return true
    }

    /// Bitrate ceilings in bytes/second over a one-second window. The encoder
    /// may not overshoot this, which is what keeps a burst from starving the
    /// rest of a 5 GHz Wi-Fi link.
    private func dataRateLimits(kbps: Int, factor: Double) -> CFArray {
        let bytesPerSecond = max(500, kbps) * 1000 / 8
        return [Int(Double(bytesPerSecond) * factor), 1.0] as CFArray
    }

    // These three keys were introduced in newer VideoToolbox headers than the
    // macOS 14 SDK CI builds against, and the Swift compiler needs the symbol
    // to exist at compile time. VideoToolbox property keys are plain CFStrings,
    // so constructing them by value keeps the build SDK-independent. On an OS
    // that does not know a key, VTSessionSetProperty rejects it and we fall
    // back to the long-standing AverageBitRate + DataRateLimits pair.
    private static let variableBitRateKey = "VariableBitRate" as CFString
    private static let vbvMaxBitRateKey = "VBVMaxBitRate" as CFString
    private static let constantQualityFactorKey = "ConstantQualityFactor" as CFString

    private func applyRateControl(bitrateKbps: Int) {
        let bps = max(500, bitrateKbps) * 1000

        switch rateControl {
        case .quality:
            // Constant quality with the negotiated rate as a hard ceiling.
            // Text and UI edges keep their detail; motion is allowed to
            // spend up to the cap for a moment.
            if setProperty(Self.constantQualityFactorKey, NSNumber(value: qualityFactor)),
               setProperty(kVTCompressionPropertyKey_DataRateLimits,
                           dataRateLimits(kbps: bitrateKbps, factor: 1.15)) {
                return
            }
            fallthrough
        case .vbr:
            // Native variable-rate mode (macOS 26+): the encoder allocates
            // bits to complex frames and clamps the peak to 1.5x the target.
            let applied = setProperty(Self.variableBitRateKey, NSNumber(value: bps))
                && setProperty(Self.vbvMaxBitRateKey, NSNumber(value: bps * 3 / 2))
            if applied {
                return
            }
            // Older macOS (or an encoder that rejected the modern keys): the
            // long-standing average + hard data-rate-limit pair.
            setProperty(kVTCompressionPropertyKey_AverageBitRate, NSNumber(value: bps))
            setProperty(kVTCompressionPropertyKey_DataRateLimits, dataRateLimits(kbps: bitrateKbps, factor: 1.5))
        }
    }

    func setBitrate(kbps: Int) {
        applyRateControl(bitrateKbps: kbps)
        log("encoder bitrate -> \(kbps) kbps (\(codec.label), \(rateControl.rawValue))")
    }

    func requestKeyframe() {
        keyframeLock.lock()
        forceKeyframeFlag = true
        keyframeLock.unlock()
    }

    func encode(pixelBuffer: CVPixelBuffer, ptsMicros: UInt64) {
        guard let session else { return }

        keyframeLock.lock()
        let force = forceKeyframeFlag
        forceKeyframeFlag = false
        keyframeLock.unlock()

        var frameProperties: CFDictionary?
        if force {
            frameProperties = [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary
        }

        var infoFlags: VTEncodeInfoFlags = []
        let pts = CMTime(value: CMTimeValue(ptsMicros), timescale: 1_000_000)
        let status = VTCompressionSessionEncodeFrame(
            session,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: pts,
            duration: .invalid,
            frameProperties: frameProperties,
            sourceFrameRefcon: nil,
            infoFlagsOut: &infoFlags
        )
        if status != noErr {
            log("encode failed (\(status))")
        }
    }

    func handleEncodedFrame(_ sampleBuffer: CMSampleBuffer) {
        guard let format = CMSampleBufferGetFormatDescription(sampleBuffer),
              let block = CMSampleBufferGetDataBuffer(sampleBuffer)
        else {
            return
        }

        var isKeyframe = true
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
           let first = attachments.first,
           let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool {
            isKeyframe = !notSync
        }

        var annexB = Data()
        if isKeyframe {
            guard appendParameterSets(format: format, to: &annexB) else { return }
        }

        var totalLength = 0
        var dataPointer: UnsafeMutablePointer<Int8>?
        let blockStatus = CMBlockBufferGetDataPointer(
            block,
            atOffset: 0,
            lengthAtOffsetOut: nil,
            totalLengthOut: &totalLength,
            dataPointerOut: &dataPointer
        )
        guard blockStatus == kCMBlockBufferNoErr, let base = dataPointer, totalLength > 0 else { return }

        let bytes = UnsafeRawPointer(base).assumingMemoryBound(to: UInt8.self)
        let startCode: [UInt8] = [0, 0, 0, 1]
        var offset = 0

        var nalHeaderLength: Int32 = 4
        if codec == .hevc {
            CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                format,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: nil,
                nalUnitHeaderLengthOut: &nalHeaderLength
            )
        } else {
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: nil,
                nalUnitHeaderLengthOut: &nalHeaderLength
            )
        }
        let lengthSize = max(1, min(4, Int(nalHeaderLength)))

        while offset + lengthSize <= totalLength {
            var length = 0
            for index in 0..<lengthSize {
                length = (length << 8) | Int(bytes[offset + index])
            }
            offset += lengthSize
            guard length > 0, offset + length <= totalLength else { break }
            annexB.append(contentsOf: startCode)
            annexB.append(bytes.advanced(by: offset), count: length)
            offset += length
        }

        guard !annexB.isEmpty else { return }

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let seconds = CMTimeGetSeconds(pts)
        var ptsMicros: UInt64 = seconds.isFinite && seconds >= 0
            ? UInt64(seconds * 1_000_000)
            : 0
        if basePtsMicros == nil {
            basePtsMicros = ptsMicros
        }
        if let base = basePtsMicros, ptsMicros >= base {
            ptsMicros -= base
        }

        onFrame?(VideoFrame(ptsMicros: ptsMicros, keyframe: isKeyframe, data: annexB))
    }

    private func appendParameterSets(format: CMFormatDescription, to data: inout Data) -> Bool {
        var count = 0
        var nalHeaderLength: Int32 = 0
        let first: OSStatus
        if codec == .hevc {
            first = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                format,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: &count,
                nalUnitHeaderLengthOut: &nalHeaderLength
            )
        } else {
            first = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: &count,
                nalUnitHeaderLengthOut: &nalHeaderLength
            )
        }
        guard first == noErr, count > 0 else { return false }

        for index in 0..<count {
            var pointer: UnsafePointer<UInt8>?
            var size = 0
            let status: OSStatus
            if codec == .hevc {
                status = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    format,
                    parameterSetIndex: index,
                    parameterSetPointerOut: &pointer,
                    parameterSetSizeOut: &size,
                    parameterSetCountOut: nil,
                    nalUnitHeaderLengthOut: nil
                )
            } else {
                status = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format,
                    parameterSetIndex: index,
                    parameterSetPointerOut: &pointer,
                    parameterSetSizeOut: &size,
                    parameterSetCountOut: nil,
                    nalUnitHeaderLengthOut: nil
                )
            }
            guard status == noErr, let parameterSet = pointer, size > 0 else { return false }
            data.append(contentsOf: [0, 0, 0, 1])
            data.append(parameterSet, count: size)
        }
        return true
    }

    func invalidate() {
        if let session {
            VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(session)
        }
        session = nil
    }
}
