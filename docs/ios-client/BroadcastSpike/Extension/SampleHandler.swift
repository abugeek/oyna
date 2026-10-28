import Darwin
import Network
import ReplayKit
import VideoToolbox
import os

private let log = Logger(subsystem: "dev.orchardpane.spike", category: "broadcast")

/// Spike: can a Broadcast Upload Extension hold a VideoToolbox H.264 session and
/// a TCP listener within the extension memory ceiling? Port 5906 answers each
/// connection with one JSON line of stats; port 5905 streams length-prefixed
/// Annex B H.264.
final class SampleHandler: RPBroadcastSampleHandler, @unchecked Sendable {
    private let queue = DispatchQueue(label: "spike.net")
    private var video: NWListener?
    private var stats: NWListener?
    private var clients: [NWConnection] = []
    private var session: VTCompressionSession?
    private var frames = 0
    private var bytesOut = 0
    private var peakFootprint: UInt64 = 0
    private var started = Date()
    private var width = 0
    private var height = 0
    private var needKeyframe = true

    static func footprint() -> UInt64 {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
        let result = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        return result == KERN_SUCCESS ? info.phys_footprint : 0
    }

    override func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
        started = Date()
        do {
            let v = try NWListener(using: .tcp, on: 5905)
            v.service = NWListener.Service(name: "OrchardSpike", type: "_orchardspike._tcp")
            v.newConnectionHandler = { [weak self] connection in
                guard let self else { return }
                connection.start(queue: self.queue)
                self.clients.append(connection)
                self.needKeyframe = true
            }
            v.start(queue: queue)
            video = v
            let statsListener = try NWListener(using: .tcp, on: 5906)
            statsListener.newConnectionHandler = { [weak self] connection in
                guard let self else { return }
                connection.start(queue: self.queue)
                let line = self.statsLine() + "\n"
                connection.send(content: Data(line.utf8), completion: .contentProcessed { _ in connection.cancel() })
            }
            statsListener.start(queue: queue)
            stats = statsListener
        } catch {
            log.error("listener failed: \(error.localizedDescription)")
        }
        log.info("started, footprint \(Self.footprint())")
    }

    private func statsLine() -> String {
        let now = Self.footprint()
        peakFootprint = max(peakFootprint, now)
        let mb = { (v: UInt64) in Double(v) / 1_048_576 }
        let seconds = Int(Date().timeIntervalSince(started))
        return "{\"footprintMB\":\(mb(now)),\"peakMB\":\(mb(peakFootprint)),\"frames\":\(frames),"
            + "\"bytes\":\(bytesOut),\"clients\":\(clients.count),\"size\":\"\(width)x\(height)\",\"seconds\":\(seconds)}"
    }

    override func processSampleBuffer(_ sampleBuffer: CMSampleBuffer, with sampleBufferType: RPSampleBufferType) {
        guard sampleBufferType == .video, let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        let w = CVPixelBufferGetWidth(pixels)
        let h = CVPixelBufferGetHeight(pixels)
        if session == nil || w != width || h != height {
            if let old = session { VTCompressionSessionInvalidate(old) }
            width = w
            height = h
            var created: VTCompressionSession?
            let status = VTCompressionSessionCreate(
                allocator: nil, width: Int32(w), height: Int32(h), codecType: kCMVideoCodecType_H264,
                encoderSpecification: nil, imageBufferAttributes: nil, compressedDataAllocator: nil,
                outputCallback: nil, refcon: nil, compressionSessionOut: &created)
            guard status == noErr, let created else {
                log.error("VT create failed \(status)")
                return
            }
            VTSessionSetProperty(created, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
            VTSessionSetProperty(created, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
            VTSessionSetProperty(created, key: kVTCompressionPropertyKey_AverageBitRate, value: 8_000_000 as CFNumber)
            VTSessionSetProperty(created, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_High_AutoLevel)
            VTCompressionSessionPrepareToEncodeFrames(created)
            session = created
        }
        guard let session else { return }
        var props: CFDictionary?
        if needKeyframe {
            props = [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary
            needKeyframe = false
        }
        VTCompressionSessionEncodeFrame(
            session, imageBuffer: pixels,
            presentationTimeStamp: CMSampleBufferGetPresentationTimeStamp(sampleBuffer),
            duration: .invalid, frameProperties: props, infoFlagsOut: nil
        ) { [weak self] status, _, encoded in
            guard status == noErr, let encoded, let self else { return }
            self.queue.async { self.send(encoded) }
        }
    }

    private func send(_ sample: CMSampleBuffer) {
        guard let block = CMSampleBufferGetDataBuffer(sample) else { return }
        var annexB = Data()
        let start: [UInt8] = [0, 0, 0, 1]
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]]
        let isKey = !(attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool ?? false)
        if isKey, let format = CMSampleBufferGetFormatDescription(sample) {
            for index in 0..<2 {
                var pointer: UnsafePointer<UInt8>?
                var size = 0
                if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, parameterSetIndex: index, parameterSetPointerOut: &pointer,
                    parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil) == noErr,
                    let pointer
                {
                    annexB.append(contentsOf: start)
                    annexB.append(pointer, count: size)
                }
            }
        }
        var lengthAtOffset = 0
        var length = 0
        var data: UnsafeMutablePointer<Int8>?
        guard
            CMBlockBufferGetDataPointer(
                block, atOffset: 0, lengthAtOffsetOut: &lengthAtOffset,
                totalLengthOut: &length, dataPointerOut: &data) == noErr,
            let data, length > 0
        else { return }

        // `data` covers `lengthAtOffset` bytes, which is shorter than `length`
        // for a chained block buffer; reading `length` bytes from it over-reads.
        // Read a contiguous copy whenever the first run is not the whole buffer.
        var accessUnit = Data()
        if lengthAtOffset >= length {
            accessUnit.append(Data(bytes: data, count: length))
        } else {
            var copy = [UInt8](repeating: 0, count: length)
            guard
                CMBlockBufferCopyDataBytes(
                    block, atOffset: 0, dataLength: length,
                    destination: &copy) == kCMBlockBufferNoErr
            else { return }
            accessUnit = Data(copy)
        }
        var offset = 0
        while offset + 4 <= accessUnit.count {
            let prefix = accessUnit.startIndex + offset
            let nalLength =
                UInt32(accessUnit[prefix]) << 24 | UInt32(accessUnit[prefix + 1]) << 16
                | UInt32(accessUnit[prefix + 2]) << 8 | UInt32(accessUnit[prefix + 3])
            offset += 4
            guard nalLength > 0, Int(nalLength) <= accessUnit.count - offset else { break }
            annexB.append(contentsOf: start)
            let nalStart = accessUnit.startIndex + offset
            annexB.append(accessUnit[nalStart..<(nalStart + Int(nalLength))])
            offset += Int(nalLength)
        }
        frames += 1
        bytesOut += annexB.count
        peakFootprint = max(peakFootprint, Self.footprint())
        var framed = Data()
        var be = UInt32(annexB.count).bigEndian
        withUnsafeBytes(of: &be) { framed.append(contentsOf: $0) }
        framed.append(annexB)
        clients.removeAll { connection in
            if case .cancelled = connection.state { return true }
            if case .failed = connection.state { return true }
            return false
        }
        for client in clients { client.send(content: framed, completion: .idempotent) }
    }

    override func broadcastFinished() {
        log.info("finished, peak \(self.peakFootprint)")
        if let session { VTCompressionSessionInvalidate(session) }
        video?.cancel()
        stats?.cancel()
    }
}
