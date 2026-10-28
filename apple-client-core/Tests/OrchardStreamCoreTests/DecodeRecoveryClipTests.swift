import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox
import XCTest

@testable import OrchardStreamCore

/// Offline proof that a missing reference (a deleted P-frame) makes
/// VideoToolbox fail, that `DecodeRecoveryPolicy` asks for one keyframe, drops
/// non-key frames while waiting, and recovers on the next IDR.
///
/// Generate a clip with at least two keyframes (the host's keyframe interval is
/// 10 s). HEVC is used for the proof because VideoToolbox conceals a short
/// H.264 reference gap in this clip, while HEVC reports the same bad-data error
/// class (`-12909`) as the live stall:
///
/// ```sh
/// .build/debug/orchardpane-host --encodetest --codec hevc --seconds 12 \
///   --max-width 1920 --max-height 1080 --fps 60 --bitrate 50000 \
///   --out /tmp/ws13f/sample-hevc.bin
/// ORCHARPANE_DECODE_SAMPLE=/tmp/ws13f/sample-hevc.bin \
///   swift test -c release --filter DecodeRecoveryClipTests
/// ```
final class DecodeRecoveryClipTests: XCTestCase {
    private struct Record {
        let keyframe: Bool
        let annexB: Data
    }

    private final class OneShot: @unchecked Sendable {
        let semaphore = DispatchSemaphore(value: 0)
        var status: OSStatus = -1

        func complete(_ status: OSStatus) {
            self.status = status
            semaphore.signal()
        }
    }

    func testDeletedAccessUnitRequestsAKeyframeAndRecoversOnTheNextIDR() throws {
        guard let path = ProcessInfo.processInfo.environment["ORCHARPANE_DECODE_SAMPLE"] else {
            throw XCTSkip("set ORCHARPANE_DECODE_SAMPLE to a 12 s --encodetest HEVC clip")
        }
        let records = try Self.loadRecords(path)
        let keyframeIndices = records.enumerated().compactMap { $0.element.keyframe ? $0.offset : nil }
        guard keyframeIndices.count >= 2 else {
            throw XCTSkip("clip needs at least two keyframes; use --seconds 12 (10 s GOP)")
        }
        let secondKeyframe = keyframeIndices[1]
        let dropStart = max(1, secondKeyframe - 60)
        let dropRange = dropStart..<(dropStart + 3)
        guard dropRange.allSatisfy({ !records[$0].keyframe }) else {
            throw XCTSkip("the chosen frames are not non-key frames")
        }

        let format = try Self.formatDescription(accessUnit: records[0].annexB)
        let sampleBuffers = try Self.sampleBuffers(records: records, format: format)
        var session: VTDecompressionSession?
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ]
        let createStatus = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: format,
            decoderSpecification: nil,
            imageBufferAttributes: attributes as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &session)
        guard createStatus == noErr, let session else {
            return XCTFail("VTDecompressionSessionCreate failed: \(createStatus)")
        }
        defer { VTDecompressionSessionInvalidate(session) }
        _ = VTSessionSetProperty(
            session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)

        var policy = DecodeRecoveryPolicy()
        policy.setConnected(true)
        var errors = 0
        var requests = 0
        var droppedWhileWaiting = 0
        var recoveredMicroseconds: UInt64?

        for (index, record) in records.enumerated() {
            let now = UInt64(index) * 16_666
            let decision = policy.videoFrame(isKeyframe: record.keyframe, at: now)
            if decision.decision == .dropWaitingForKeyframe {
                droppedWhileWaiting += 1
                continue
            }
            if let recovered = decision.recoveredAfterMicroseconds {
                recoveredMicroseconds = recovered
            }
            if dropRange.contains(index) {
                // Fault injection: never submit these access units.
                continue
            }

            let status = Self.decode(
                session: session, sampleBuffer: sampleBuffers[index])
            if status != noErr {
                errors += 1
                let action = policy.decodeFailed(at: now, status: Int32(status))
                if action.requestKeyframe { requests += 1 }
            }
        }

        print(
            "DECODE_RECOVERY clip=\(path) ks=\(keyframeIndices) errors=\(errors) "
                + "requests=\(requests) dropped=\(droppedWhileWaiting) "
                + "recovered_ms=\((recoveredMicroseconds ?? 0) / 1_000)")
        XCTAssertGreaterThan(errors, 0, "deleting P-frames did not produce a VT error")
        XCTAssertEqual(requests, 1, "a clustered burst should send one request")
        XCTAssertEqual(policy.totalDecodeFailures, errors)
        XCTAssertGreaterThan(droppedWhileWaiting, 0, "non-key frames must be dropped while waiting")
        XCTAssertEqual(policy.totalRecoveries, 1)
        XCTAssertEqual(policy.totalKeyframeRequests, requests)
        let recovered = try XCTUnwrap(recoveredMicroseconds)
        XCTAssertGreaterThan(recovered, 0)
        XCTAssertLessThanOrEqual(recovered, UInt64(records.count) * 16_666)
        XCTAssertEqual(policy.phase, .streaming)
    }

    private static func decode(
        session: VTDecompressionSession,
        sampleBuffer: CMSampleBuffer
    ) -> OSStatus {
        let oneShot = OneShot()
        var infoFlags: VTDecodeInfoFlags = []
        let status = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: sampleBuffer,
            flags: [],
            infoFlagsOut: &infoFlags
        ) { outputStatus, _, _, _, _ in
            oneShot.complete(outputStatus)
        }
        if status != noErr { return status }
        guard oneShot.semaphore.wait(timeout: .now() + 5) == .success else {
            return -1
        }
        return oneShot.status
    }

    private static func loadRecords(_ path: String) throws -> [Record] {
        let data = try Data(contentsOf: URL(fileURLWithPath: path))
        var records: [Record] = []
        var offset = 0
        while offset + 5 <= data.count {
            let length = Int(data[offset]) << 24 | Int(data[offset + 1]) << 16
                | Int(data[offset + 2]) << 8 | Int(data[offset + 3])
            guard length > 1, offset + 4 + length <= data.count else {
                throw NSError(domain: "DecodeRecovery", code: 1,
                              userInfo: [NSLocalizedDescriptionKey: "truncated clip"])
            }
            records.append(
                Record(
                    keyframe: data[offset + 4] != 0,
                    annexB: data.subdata(in: (offset + 5)..<(offset + 4 + length))))
            offset += 4 + length
        }
        return records
    }

    private static func formatDescription(
        accessUnit: Data
    ) throws -> CMVideoFormatDescription {
        let codec = try codec(of: accessUnit)
        let nals = AnnexB.split(accessUnit)
        let types = codec.parameterSetTypes
        let selected = nals.filter { nal in
            guard let first = nal.first else { return false }
            return types.contains(codec.nalType(first))
        }
        guard selected.count >= types.count else {
            throw NSError(domain: "DecodeRecovery", code: 2,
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
                      let baseSize = sizeBuffer.baseAddress else { return OSStatus(-1) }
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
            throw NSError(domain: "DecodeRecovery", code: 3,
                          userInfo: [NSLocalizedDescriptionKey: "format description \(status)"])
        }
        return format
    }

    private static func codec(of accessUnit: Data) throws -> VideoCodec {
        for nal in AnnexB.split(accessUnit) {
            guard let first = nal.first else { continue }
            if VideoCodec.h264.nalType(first) == 7 { return .h264 }
            if VideoCodec.hevc.nalType(first) == 32 { return .hevc }
        }
        throw NSError(domain: "DecodeRecovery", code: 4,
                      userInfo: [NSLocalizedDescriptionKey: "no SPS/VPS"])
    }

    private static func sampleBuffers(
        records: [Record],
        format: CMVideoFormatDescription
    ) throws -> [CMSampleBuffer] {
        let codec = try codec(of: records[0].annexB)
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
                throw NSError(domain: "DecodeRecovery", code: 5,
                              userInfo: [NSLocalizedDescriptionKey: "sample buffer \(status)"])
            }
            buffers.append(sampleBuffer)
        }
        return buffers
    }
}
