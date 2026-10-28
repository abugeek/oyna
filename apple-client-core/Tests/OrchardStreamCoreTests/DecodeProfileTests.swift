import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox
import XCTest

@testable import OrchardStreamCore

/// Offline decode profiling for WS-13d TASK 2.
///
/// Run it against an `orchardpane-host --encodetest` clip:
///
/// ```sh
/// ORCHARPANE_DECODE_SAMPLE=/tmp/ws13d/sample-h264.bin \
///   swift test -c release --filter DecodeProfileTests
/// ```
///
/// The test is skipped when the variable is absent, so the normal suite does
/// not depend on a generated file. It feeds the same access units at 60 fps
/// through several VTDecompressionSession configurations and prints a
/// `DECODE_PROFILE` line per configuration.
final class DecodeProfileTests: XCTestCase {
    private struct Record {
        let keyframe: Bool
        let annexB: Data
    }

    private struct Configuration {
        let name: String
        let pixelFormat: OSType
        let requireHardware: Bool
        let asynchronous: Bool
        let realTime: Bool
    }

    private struct Snapshot {
        let submitToOutput: [UInt32]
        let callDuration: [UInt32]
        let callbackBody: [UInt32]
        let failures: Int
    }

    private final class Collector: @unchecked Sendable {
        private let condition = NSCondition()
        private var submitToOutput: [UInt32] = []
        private var callDuration: [UInt32] = []
        private var callbackBody: [UInt32] = []
        private var completed = 0
        private var failures = 0
        private var wrapResult: String?

        func recordWrap(_ succeeded: Bool) {
            condition.lock()
            if wrapResult == nil { wrapResult = succeeded ? "ok" : "failed" }
            condition.unlock()
        }

        func wrapStatus() -> String {
            condition.lock()
            defer { condition.unlock() }
            return wrapResult ?? "none"
        }

        func record(
            submitUs: UInt64,
            outputUs: UInt64,
            bodyEndUs: UInt64,
            callUs: UInt32?,
            status: OSStatus,
            record: Bool
        ) {
            condition.lock()
            completed += 1
            if status != noErr {
                failures += 1
            } else if record {
                submitToOutput.append(UInt32(clamping: outputUs &- submitUs))
                callbackBody.append(UInt32(clamping: bodyEndUs &- outputUs))
                if let callUs { callDuration.append(callUs) }
            }
            condition.signal()
            condition.unlock()
        }

        func recordCall(_ callUs: UInt32, record: Bool) {
            guard record else { return }
            condition.lock()
            callDuration.append(callUs)
            condition.unlock()
        }

        func waitForCompletion(_ count: Int) {
            condition.lock()
            while completed < count {
                condition.wait()
            }
            condition.unlock()
        }

        func snapshot() -> Snapshot {
            condition.lock()
            defer { condition.unlock() }
            return Snapshot(
                submitToOutput: submitToOutput,
                callDuration: callDuration,
                callbackBody: callbackBody,
                failures: failures)
        }
    }

    func testDecodeProfileOfLocalSample() throws {
        guard let path = ProcessInfo.processInfo.environment["ORCHARPANE_DECODE_SAMPLE"] else {
            throw XCTSkip("set ORCHARPANE_DECODE_SAMPLE to an orchardpane-host --encodetest clip")
        }
        let records = try Self.loadRecords(path)
        guard let firstKeyframe = records.first(where: \.keyframe) else {
            return XCTFail("clip has no keyframe")
        }
        let codec = try Self.codec(of: firstKeyframe.annexB)
        let format = try Self.formatDescription(codec: codec, accessUnit: firstKeyframe.annexB)
        let sampleBuffers = try Self.sampleBuffers(records: records, format: format, codec: codec)
        print("DECODE_PROFILE clip=\(path) codec=\(codec.name) frames=\(records.count)")

        let configurations = [
            Configuration(
                name: "bgra_current", pixelFormat: kCVPixelFormatType_32BGRA,
                requireHardware: false, asynchronous: false, realTime: true),
            Configuration(
                name: "bgra_hw", pixelFormat: kCVPixelFormatType_32BGRA,
                requireHardware: true, asynchronous: false, realTime: true),
            Configuration(
                name: "nv12_420v", pixelFormat: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                requireHardware: false, asynchronous: false, realTime: true),
            Configuration(
                name: "nv12_420v_hw", pixelFormat: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                requireHardware: true, asynchronous: false, realTime: true),
            Configuration(
                name: "nv12_420v_hw_async", pixelFormat: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                requireHardware: true, asynchronous: true, realTime: true),
            Configuration(
                name: "nv12_420f_hw", pixelFormat: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                requireHardware: true, asynchronous: false, realTime: true),
        ]
        for configuration in configurations {
            Self.measure(
                configuration, sampleBuffers: sampleBuffers, format: format)
        }
    }

    private static func measure(
        _ configuration: Configuration,
        sampleBuffers: [CMSampleBuffer],
        format: CMVideoFormatDescription
    ) {
        var specification: CFDictionary?
        if configuration.requireHardware {
            specification =
                [
                    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: kCFBooleanTrue
                ] as CFDictionary
        }
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: configuration.pixelFormat,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]
        var session: VTDecompressionSession?
        let createStatus = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: format,
            decoderSpecification: specification,
            imageBufferAttributes: attributes as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &session)
        guard createStatus == noErr, let session else {
            print("DECODE_PROFILE \(configuration.name) create_failed=\(createStatus)")
            return
        }
        defer { VTDecompressionSessionInvalidate(session) }
        if configuration.realTime {
            _ = VTSessionSetProperty(
                session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        } else {
            _ = VTSessionSetProperty(
                session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanFalse)
        }

        let collector = Collector()
        let flags = VTDecodeFrameFlags(rawValue: configuration.asynchronous ? 1 : 0)
        let warmup = 30
        let started = DispatchTime.now().uptimeNanoseconds
        var submitted = 0
        var measured = 0
        for (index, sampleBuffer) in sampleBuffers.enumerated() {
            let due = started + UInt64(index) * 16_666_667
            let now = DispatchTime.now().uptimeNanoseconds
            if due > now {
                Thread.sleep(forTimeInterval: Double(due - now) / 1_000_000_000)
            }
            let submitUs = monotonicMicroseconds()
            let record = index >= warmup
            var infoFlags: VTDecodeInfoFlags = []
            let status = VTDecompressionSessionDecodeFrame(
                session,
                sampleBuffer: sampleBuffer,
                flags: flags,
                infoFlagsOut: &infoFlags
            ) { status, _, imageBuffer, presentationTime, _ in
                let outputUs = monotonicMicroseconds()
                if index == warmup, let imageBuffer {
                    collector.recordWrap(
                        Self.canWrap(imageBuffer, presentationTime: presentationTime))
                }
                collector.record(
                    submitUs: submitUs,
                    outputUs: outputUs,
                    bodyEndUs: monotonicMicroseconds(),
                    callUs: nil,
                    status: status,
                    record: record)
            }
            let callUs = UInt32(clamping: monotonicMicroseconds() &- submitUs)
            if status == noErr {
                submitted += 1
                collector.waitForCompletion(submitted)
                if record { measured += 1 }
                collector.recordCall(callUs, record: record)
            } else {
                collector.record(
                    submitUs: submitUs,
                    outputUs: submitUs,
                    bodyEndUs: submitUs,
                    callUs: nil,
                    status: status,
                    record: false)
            }
        }
        _ = VTDecompressionSessionFinishDelayedFrames(session)
        let hardware = hardwareStatus(session)
        let snapshot = collector.snapshot()
        let p50 = histogram(snapshot.submitToOutput, percentile: 50)
        let p95 = histogram(snapshot.submitToOutput, percentile: 95)
        let p99 = histogram(snapshot.submitToOutput, percentile: 99)
        let body95 = histogram(snapshot.callbackBody, percentile: 95)
        let call50 = histogram(snapshot.callDuration, percentile: 50)
        let call95 = histogram(snapshot.callDuration, percentile: 95)
        print(
            "DECODE_PROFILE \(configuration.name) hw=\(hardware) "
                + "n=\(snapshot.submitToOutput.count) failures=\(snapshot.failures) "
                + "submit_to_output_us=\(p50)/\(p95)/\(p99) "
                + "call_return_us=\(call50)/\(call95) "
                + "callback_body_p95_us=\(body95) wrap=\(collector.wrapStatus()) "
                + "measured=\(measured)")
    }

    /// Confirms the production present path can wrap the decoded buffer into a
    /// CMSampleBuffer (the same two calls as NativeRenderer.present).
    private static func canWrap(_ imageBuffer: CVImageBuffer, presentationTime: CMTime) -> Bool {
        var format: CMVideoFormatDescription?
        guard
            CMVideoFormatDescriptionCreateForImageBuffer(
                allocator: kCFAllocatorDefault,
                imageBuffer: imageBuffer,
                formatDescriptionOut: &format) == noErr,
            let format
        else { return false }
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: presentationTime,
            decodeTimeStamp: .invalid)
        var sampleBuffer: CMSampleBuffer?
        return CMSampleBufferCreateReadyWithImageBuffer(
            allocator: kCFAllocatorDefault,
            imageBuffer: imageBuffer,
            formatDescription: format,
            sampleTiming: &timing,
            sampleBufferOut: &sampleBuffer) == noErr && sampleBuffer != nil
    }

    private static func hardwareStatus(_ session: VTDecompressionSession) -> String {
        var value: CFTypeRef?
        let status = VTSessionCopyProperty(
            session,
            key: kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder as CFString,
            allocator: kCFAllocatorDefault,
            valueOut: &value)
        guard status == noErr, let value else { return "unknown(\(status))" }
        if let number = value as? NSNumber {
            return number.boolValue ? "hardware" : "software"
        }
        if let flag = value as? Bool {
            return flag ? "hardware" : "software"
        }
        return "unknown(type)"
    }

    private static func histogram(_ values: [UInt32], percentile: UInt8) -> UInt32 {
        let histogram = LatencyHistogram()
        for value in values { histogram.record(microseconds: value) }
        let result = histogram.takePercentiles()
        switch percentile {
        case 50: return result.p50Microseconds
        case 95: return result.p95Microseconds
        default: return result.p99Microseconds
        }
    }

    private static func loadRecords(_ path: String) throws -> [Record] {
        let data = try Data(contentsOf: URL(fileURLWithPath: path))
        var records: [Record] = []
        var offset = 0
        while offset + 5 <= data.count {
            let length =
                Int(data[offset]) << 24 | Int(data[offset + 1]) << 16
                | Int(data[offset + 2]) << 8 | Int(data[offset + 3])
            guard length > 1, offset + 4 + length <= data.count else {
                throw NSError(
                    domain: "DecodeProfile", code: 1,
                    userInfo: [NSLocalizedDescriptionKey: "truncated clip"])
            }
            let keyframe = data[offset + 4] != 0
            let annexB = data.subdata(in: (offset + 5)..<(offset + 4 + length))
            records.append(Record(keyframe: keyframe, annexB: annexB))
            offset += 4 + length
        }
        return records
    }

    private static func codec(of accessUnit: Data) throws -> VideoCodec {
        for nal in AnnexB.split(accessUnit) {
            guard let first = nal.first else { continue }
            if VideoCodec.h264.nalType(first) == 7 { return .h264 }
            if VideoCodec.hevc.nalType(first) == 32 { return .hevc }
        }
        throw NSError(
            domain: "DecodeProfile", code: 2,
            userInfo: [NSLocalizedDescriptionKey: "no SPS/VPS in keyframe"])
    }

    private static func formatDescription(
        codec: VideoCodec,
        accessUnit: Data
    ) throws -> CMVideoFormatDescription {
        let nals = AnnexB.split(accessUnit)
        let types = codec.parameterSetTypes
        let selected = nals.filter { nal in
            guard let first = nal.first else { return false }
            return types.contains(codec.nalType(first))
        }
        guard selected.count >= types.count else {
            throw NSError(
                domain: "DecodeProfile", code: 3,
                userInfo: [NSLocalizedDescriptionKey: "missing parameter sets"])
        }
        var allocations: [UnsafeMutablePointer<UInt8>] = []
        defer { for pointer in allocations { pointer.deallocate() } }
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        for nal in selected {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: nal.count)
            nal.copyBytes(to: pointer, count: nal.count)
            allocations.append(pointer)
            pointers.append(UnsafePointer(pointer))
            sizes.append(nal.count)
        }
        var format: CMVideoFormatDescription?
        let status = pointers.withUnsafeBufferPointer { pointerBuffer in
            sizes.withUnsafeBufferPointer { sizeBuffer in
                guard let basePointer = pointerBuffer.baseAddress,
                    let baseSize = sizeBuffer.baseAddress
                else { return OSStatus(-1) }
                switch codec {
                case .h264:
                    return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: selected.count,
                        parameterSetPointers: basePointer,
                        parameterSetSizes: baseSize,
                        nalUnitHeaderLength: 4,
                        formatDescriptionOut: &format)
                case .hevc:
                    return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: selected.count,
                        parameterSetPointers: basePointer,
                        parameterSetSizes: baseSize,
                        nalUnitHeaderLength: 4,
                        extensions: nil,
                        formatDescriptionOut: &format)
                case .av1:
                    return OSStatus(-2)
                }
            }
        }
        guard status == noErr, let format else {
            throw NSError(
                domain: "DecodeProfile", code: 4,
                userInfo: [NSLocalizedDescriptionKey: "format description \(status)"])
        }
        return format
    }

    private static func sampleBuffers(
        records: [Record],
        format: CMVideoFormatDescription,
        codec: VideoCodec
    ) throws -> [CMSampleBuffer] {
        var buffers: [CMSampleBuffer] = []
        for (index, record) in records.enumerated() {
            let (block, size) = try AnnexB.makeAVCCBlockBuffer(record.annexB, codec: codec)
            var timing = CMSampleTimingInfo(
                duration: CMTime(value: 1, timescale: 60),
                presentationTimeStamp: CMTime(value: CMTimeValue(index), timescale: 60),
                decodeTimeStamp: .invalid)
            var sampleSize = size
            var sampleBuffer: CMSampleBuffer?
            let status = CMSampleBufferCreateReady(
                allocator: kCFAllocatorDefault,
                dataBuffer: block,
                formatDescription: format,
                sampleCount: 1,
                sampleTimingEntryCount: 1,
                sampleTimingArray: &timing,
                sampleSizeEntryCount: 1,
                sampleSizeArray: &sampleSize,
                sampleBufferOut: &sampleBuffer)
            guard status == noErr, let sampleBuffer else {
                throw NSError(
                    domain: "DecodeProfile", code: 5,
                    userInfo: [NSLocalizedDescriptionKey: "sample buffer \(status)"])
            }
            buffers.append(sampleBuffer)
        }
        return buffers
    }

    private static func monotonicMicroseconds() -> UInt64 {
        DispatchTime.now().uptimeNanoseconds / 1_000
    }
}
