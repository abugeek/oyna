import Foundation
import VideoToolbox
import CoreMedia
import CoreVideo
import OrchardStreamCore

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
    private let baseLock = NSLock()
    private let captureHostLock = NSLock()
    /// PTS -> the capture stage and encode submission time for that frame.
    private var pendingByPts: [UInt64: PendingFrame] = [:]

    private struct PendingFrame {
        let captureHostUs: UInt64
        let captureUs: UInt32?
        let encodeStartUs: UInt64
    }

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

    private var hardwareEncoderID: String {
        switch codec {
        case .h264: return "com.apple.videotoolbox.videoencoder.ave.avc"
        case .hevc: return "com.apple.videotoolbox.videoencoder.ave.hevc"
        }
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
        // control. At high frame rates that combination can select the
        // software HEVC encoder, which rejects constant quality. The named
        // hardware encoder is the fallback: it supports CQ at 120 fps, but not
        // low-latency rate control, so it is a deliberate trade.
        let lowLatencySpec: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true,
            kVTVideoEncoderSpecification_EnableLowLatencyRateControl as String: true,
        ]
        let hardwareSpec: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true,
            kVTVideoEncoderSpecification_EncoderID as String: hardwareEncoderID,
        ]

        var usedLowLatency = true
        var (status, sessionOut) = makeSession(lowLatencySpec as CFDictionary)
        if status != noErr {
            log("low-latency encoder spec unavailable (\(status)); requesting the hardware encoder")
            usedLowLatency = false
            (status, sessionOut) = makeSession(hardwareSpec as CFDictionary)
        }
        if status != noErr {
            log("hardware encoder spec unavailable (\(status)); using the default encoder")
            usedLowLatency = false
            (status, sessionOut) = makeSession(nil)
        }
        guard status == noErr, let session = sessionOut else {
            throw HostError.encoder("VTCompressionSessionCreate(\(codec.label)) failed (\(status))")
        }
        self.session = session

        var qualityApplied = configureSession(bitrateKbps: bitrateKbps, lowLatency: usedLowLatency)
        if rateControl == .quality, !qualityApplied, usedLowLatency {
            // Low-latency rate control won video encoder selection but lost
            // ConstantQualityFactor. Try the explicit AVE encoder ID without
            // the low-latency spec. This is the important path for 1440p120:
            // the software fallback otherwise spends the whole budget with
            // average-bitrate control and cannot keep up.
            log("low-latency encoder rejected constant quality; retrying with the hardware encoder")
            let (fallbackStatus, fallbackOut) = makeSession(hardwareSpec as CFDictionary)
            if fallbackStatus == noErr, let fallback = fallbackOut {
                VTCompressionSessionInvalidate(session)
                self.session = fallback
                usedLowLatency = false
                qualityApplied = configureSession(bitrateKbps: bitrateKbps, lowLatency: false)
            } else {
                log("hardware encoder fallback failed (\(fallbackStatus)); keeping the low-latency encoder")
                self.session = session
            }
        }
        if rateControl == .quality, !qualityApplied {
            log("encoder does not support constant quality; using its fallback rate control")
        }

        guard let finalSession = self.session else {
            throw HostError.encoder("encoder session disappeared during setup")
        }
        let prepare = VTCompressionSessionPrepareToEncodeFrames(finalSession)
        if prepare != noErr {
            throw HostError.encoder("PrepareToEncodeFrames failed (\(prepare))")
        }
        let qualityDetail = rateControl == .quality ? String(format: " %.2f", qualityFactor) : ""
        log("encoder ready: \(width)x\(height) \(codec.label) @ \(bitrateKbps) kbps, \(fps) fps, \(rateControl.rawValue)\(qualityDetail), \(usedLowLatency ? "low-latency" : "hardware")")
    }

    /// Applies the common session properties and rate control. Returns whether
    /// constant-quality mode was accepted. VBR returns true when one of its
    /// rate-control paths was applied.
    private func configureSession(bitrateKbps: Int, lowLatency: Bool) -> Bool {
        setProperty(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
        setProperty(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
        // No temporal layers: every frame is useful immediately, which keeps
        // latency down and lets WebCodecs decode each access unit on arrival.
        setProperty(kVTCompressionPropertyKey_AllowTemporalCompression, kCFBooleanFalse)
        // Never hold a frame waiting for a future reference frame. Only the
        // low-latency encoder advertises support for this; the hardware-only
        // fallback rejects it and relies on RealTime + no reordering.
        if lowLatency {
            setProperty(kVTCompressionPropertyKey_MaxFrameDelayCount, NSNumber(value: 0))
        }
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

        return applyRateControl(bitrateKbps: bitrateKbps)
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

    @discardableResult
    private func applyRateControl(bitrateKbps: Int) -> Bool {
        let bps = max(500, bitrateKbps) * 1000

        if rateControl == .quality {
            // Constant quality with the negotiated rate as a hard ceiling.
            // Text and UI edges keep their detail; motion is allowed to
            // spend up to the cap for a moment.
            if setProperty(Self.constantQualityFactorKey, NSNumber(value: qualityFactor)),
               setProperty(kVTCompressionPropertyKey_DataRateLimits,
                           dataRateLimits(kbps: bitrateKbps, factor: 1.15)) {
                return true
            }
        }

        // Native variable-rate mode (macOS 26+): the encoder allocates bits to
        // complex frames and clamps the peak to 1.5x the target. This is also
        // the fallback when constant quality is unavailable.
        let applied = setProperty(Self.variableBitRateKey, NSNumber(value: bps))
            && setProperty(Self.vbvMaxBitRateKey, NSNumber(value: bps * 3 / 2))
        if applied {
            return rateControl == .vbr
        }
        // Older macOS (or an encoder that rejected the modern keys): the
        // long-standing average + hard data-rate-limit pair.
        setProperty(kVTCompressionPropertyKey_AverageBitRate, NSNumber(value: bps))
        setProperty(kVTCompressionPropertyKey_DataRateLimits, dataRateLimits(kbps: bitrateKbps, factor: 1.5))
        return rateControl == .vbr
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

    func encode(
        pixelBuffer: CVPixelBuffer,
        ptsMicros: UInt64,
        captureHostUs: UInt64,
        captureUs: UInt32? = nil
    ) {
        guard let session else { return }

        let encodeStartUs = hostMonotonicMicros()
        captureHostLock.lock()
        pendingByPts[ptsMicros] = PendingFrame(
            captureHostUs: captureHostUs, captureUs: captureUs, encodeStartUs: encodeStartUs)
        if pendingByPts.count > 32 {
            pendingByPts.removeAll(keepingCapacity: true)
        }
        captureHostLock.unlock()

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

    private func takePending(ptsMicros: UInt64) -> PendingFrame? {
        captureHostLock.lock()
        defer { captureHostLock.unlock() }
        return pendingByPts.removeValue(forKey: ptsMicros)
    }

    func handleEncodedFrame(_ sampleBuffer: CMSampleBuffer) {
        // The finished access unit is available at callback entry; the staging
        // work below belongs to send/packetisation, not encode_us.
        let finishedUs = hostMonotonicMicros()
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

        guard let layout = parameterSetLayout(format: format, includeSets: isKeyframe) else { return }
        let parameterSets = layout.sets
        let lengthSize = max(1, min(4, Int(layout.headerLength)))

        // `CMBlockBufferGetDataPointer` only guarantees the first contiguous
        // run, which is shorter than the buffer for a chained block; reading
        // the total length from it over-reads. BlockBufferBytes borrows a
        // contiguous buffer and copies a chained one once.
        guard let accessUnit = try? BlockBufferBytes(block: block) else {
            log("dropped encoded frame: block buffer has no data")
            return
        }
        let nalUnits = AVCC.nalUnits(in: accessUnit.bytes, count: accessUnit.count, lengthSize: lengthSize)

        var total = parameterSets.reduce(0) { $0 + 4 + $1.1 }
        for unit in nalUnits { total += 4 + unit.length }
        guard total > 0, let (staging, destination) = makeStagingBlock(length: total) else {
            return
        }

        var writeOffset = 0
        // SE-0349: since Swift 5.7 a raw-pointer storeBytes may target an
        // unaligned address, so these 4-byte start codes are safe anywhere.
        for (pointer, size) in parameterSets {
            destination.advanced(by: writeOffset)
                .storeBytes(of: UInt32(1).bigEndian, as: UInt32.self)
            writeOffset += 4
            destination.advanced(by: writeOffset).copyMemory(from: pointer, byteCount: size)
            writeOffset += size
        }
        for unit in nalUnits {
            destination.advanced(by: writeOffset)
                .storeBytes(of: UInt32(1).bigEndian, as: UInt32.self)
            writeOffset += 4
            destination.advanced(by: writeOffset)
                .copyMemory(from: accessUnit.bytes.advanced(by: unit.offset), byteCount: unit.length)
            writeOffset += unit.length
        }
        guard writeOffset == total, let buffer = RetainedFrameBlock(block: staging) else {
            log("dropped encoded frame: staging block is not one contiguous range")
            return
        }

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let seconds = CMTimeGetSeconds(pts)
        let rawPtsMicros: UInt64 = seconds.isFinite && seconds >= 0
            ? UInt64(seconds * 1_000_000)
            : 0
        let pending = takePending(ptsMicros: rawPtsMicros)
        let captureHostUs = pending?.captureHostUs ?? finishedUs
        let encodeUs: UInt32?
        if let pending {
            encodeUs = UInt32(clamping: finishedUs >= pending.encodeStartUs
                ? finishedUs - pending.encodeStartUs
                : 0)
        } else {
            encodeUs = nil
        }
        var ptsMicros = rawPtsMicros
        baseLock.lock()
        if basePtsMicros == nil {
            basePtsMicros = ptsMicros
        }
        let streamBase = basePtsMicros
        baseLock.unlock()
        if let base = streamBase, ptsMicros >= base {
            ptsMicros -= base
        }

        onFrame?(VideoFrame(ptsMicros: ptsMicros,
                            captureHostUs: captureHostUs,
                            captureUs: pending?.captureUs,
                            encodeUs: encodeUs,
                            keyframe: isKeyframe,
                            buffer: .block(buffer)))
    }

    /// Maps a host-clock timestamp (microseconds, same clock as the capture
    /// sample buffers) onto the stream timeline used for video PTS. Returns nil
    /// before the first frame is encoded or for samples older than it.
    func streamPts(hostMicros: UInt64) -> UInt64? {
        baseLock.lock()
        defer { baseLock.unlock() }
        guard let base = basePtsMicros, hostMicros >= base else { return nil }
        return hostMicros - base
    }

    private func parameterSetLayout(
        format: CMFormatDescription,
        includeSets: Bool
    ) -> (sets: [(UnsafePointer<UInt8>, Int)], headerLength: Int32)? {
        var count = 0
        var nalHeaderLength: Int32 = 4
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
        guard first == noErr else { return nil }
        guard includeSets else { return ([], nalHeaderLength) }

        var sets: [(UnsafePointer<UInt8>, Int)] = []
        sets.reserveCapacity(count)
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
            guard status == noErr, let parameterSet = pointer, size > 0 else { return nil }
            sets.append((parameterSet, size))
        }
        return (sets, nalHeaderLength)
    }

    private func makeStagingBlock(length: Int) -> (CMBlockBuffer, UnsafeMutableRawPointer)? {
        var block: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: length,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: length,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &block
        )
        guard createStatus == kCMBlockBufferNoErr, let block else { return nil }
        var lengthAtOffset = 0
        var totalLength = 0
        var pointer: UnsafeMutablePointer<Int8>?
        let pointerStatus = CMBlockBufferGetDataPointer(
            block,
            atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset,
            totalLengthOut: &totalLength,
            dataPointerOut: &pointer
        )
        guard pointerStatus == kCMBlockBufferNoErr, let pointer, totalLength == length else {
            return nil
        }
        return (block, UnsafeMutableRawPointer(pointer))
    }

    func invalidate() {
        if let session {
            VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(session)
        }
        session = nil
    }
}
