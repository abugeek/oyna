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

private func orchardEncoderOutputCallback(
    refcon: UnsafeMutableRawPointer?,
    sourceFrameRefcon: UnsafeMutableRawPointer?,
    status: OSStatus,
    infoFlags: VTEncodeInfoFlags,
    sampleBuffer: CMSampleBuffer?
) {
    guard status == noErr, let sampleBuffer, let refcon else { return }
    Unmanaged<H264Encoder>.fromOpaque(refcon).takeUnretainedValue().handleEncodedFrame(sampleBuffer)
}

/// Hardware H.264 encoder fed directly with the NV12 buffers ScreenCaptureKit
/// produces. Output is Annex-B so it can be handed to WebCodecs without an
/// avcC description.
final class H264Encoder {
    let width: Int
    let height: Int
    var onFrame: ((VideoFrame) -> Void)?

    private let fps: Int
    private var session: VTCompressionSession?
    private let keyframeLock = NSLock()
    private var forceKeyframeFlag = false
    private var basePtsMicros: UInt64?

    private init(width: Int, height: Int, fps: Int) {
        self.width = width
        self.height = height
        self.fps = fps
    }

    static func create(width: Int, height: Int, fps: Int, bitrateKbps: Int) throws -> H264Encoder {
        let encoder = H264Encoder(width: width, height: height, fps: fps)
        try encoder.setupSession(bitrateKbps: bitrateKbps)
        return encoder
    }

    private func setupSession(bitrateKbps: Int) throws {
        var sessionOut: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: Int32(width),
            height: Int32(height),
            codecType: kCMVideoCodecType_H264,
            encoderSpecification: nil,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: orchardEncoderOutputCallback,
            refcon: Unmanaged.passUnretained(self).toOpaque(),
            compressionSessionOut: &sessionOut
        )
        guard status == noErr, let session = sessionOut else {
            throw HostError.encoder("VTCompressionSessionCreate failed (\(status))")
        }
        self.session = session

        setProperty(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
        setProperty(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
        setProperty(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel)
        setProperty(kVTCompressionPropertyKey_ExpectedFrameRate, NSNumber(value: fps))
        setProperty(kVTCompressionPropertyKey_AverageBitRate, NSNumber(value: max(500, bitrateKbps) * 1000))
        // VBR can burst well past AverageBitRate on high-motion frames; cap it at
        // 1.5x over a one-second window so Wi-Fi links are not flooded.
        setProperty(kVTCompressionPropertyKey_DataRateLimits, dataRateLimits(kbps: bitrateKbps))
        setProperty(kVTCompressionPropertyKey_MaxKeyFrameInterval, NSNumber(value: fps * 2))
        setProperty(kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, NSNumber(value: 2.0))

        let prepare = VTCompressionSessionPrepareToEncodeFrames(session)
        if prepare != noErr {
            throw HostError.encoder("PrepareToEncodeFrames failed (\(prepare))")
        }
        log("encoder ready: \(width)x\(height) H.264 @ \(bitrateKbps) kbps, \(fps) fps")
    }

    private func setProperty(_ key: CFString, _ value: CFTypeRef?) {
        guard let session else { return }
        let status = VTSessionSetProperty(session, key: key, value: value)
        if status != noErr {
            log("encoder property \(key) failed (\(status))")
        }
    }

    private func dataRateLimits(kbps: Int) -> CFArray {
        let bytesPerSecond = max(500, kbps) * 1000 / 8
        return [bytesPerSecond * 3 / 2, 1.0] as CFArray
    }

    func setBitrate(kbps: Int) {
        setProperty(kVTCompressionPropertyKey_AverageBitRate, NSNumber(value: max(500, kbps) * 1000))
        setProperty(kVTCompressionPropertyKey_DataRateLimits, dataRateLimits(kbps: kbps))
        log("encoder bitrate -> \(kbps) kbps")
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
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            format,
            parameterSetIndex: 0,
            parameterSetPointerOut: nil,
            parameterSetSizeOut: nil,
            parameterSetCountOut: nil,
            nalUnitHeaderLengthOut: &nalHeaderLength
        )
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
        let first = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            format,
            parameterSetIndex: 0,
            parameterSetPointerOut: nil,
            parameterSetSizeOut: nil,
            parameterSetCountOut: &count,
            nalUnitHeaderLengthOut: &nalHeaderLength
        )
        guard first == noErr, count > 0 else { return false }

        for index in 0..<count {
            var pointer: UnsafePointer<UInt8>?
            var size = 0
            let status = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                parameterSetIndex: index,
                parameterSetPointerOut: &pointer,
                parameterSetSizeOut: &size,
                parameterSetCountOut: nil,
                nalUnitHeaderLengthOut: nil
            )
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
