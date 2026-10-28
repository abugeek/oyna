import AudioToolbox
import Foundation

/// 48 kHz stereo Opus encoder (20 ms frames) on top of AudioToolbox.
///
/// ScreenCaptureKit delivers audio in buffers whose length is unrelated to
/// 20 ms, so samples are queued and one Opus packet is produced per 960
/// frames. The PTS of each packet is the host-clock time of its first sample.
/// Not thread-safe: the capture queue owns it.
final class OpusEncoder {
    static let sampleRate: UInt32 = 48_000
    static let channels: UInt8 = 2
    static let samplesPerFrame = 960
    static let frameMicros: UInt64 = 20_000

    /// Whether this Mac's AudioToolbox can create an Opus encoder. Checked once.
    static let isAvailable: Bool = OpusEncoder(bitrate: 96_000) != nil

    private let converter: AudioConverterRef
    private let maxPacketSize: Int
    private var fifo: [Float] = []
    private var fifoStartMicros: UInt64 = 0
    private var feed = Feed()

    /// Input handed to the converter callback. The buffer is allocated once so
    /// its address stays valid while AudioToolbox reads it.
    private final class Feed {
        let buffer = UnsafeMutablePointer<Float>.allocate(capacity: OpusEncoder.samplesPerFrame * 2)
        var consumed = true
        deinit { buffer.deallocate() }
    }

    init?(bitrate: UInt32) {
        var input = AudioStreamBasicDescription(
            mSampleRate: Double(Self.sampleRate), mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked, mBytesPerPacket: 8,
            mFramesPerPacket: 1, mBytesPerFrame: 8, mChannelsPerFrame: 2, mBitsPerChannel: 32, mReserved: 0)
        var output = AudioStreamBasicDescription(
            mSampleRate: Double(Self.sampleRate), mFormatID: kAudioFormatOpus,
            mFormatFlags: 0, mBytesPerPacket: 0, mFramesPerPacket: UInt32(Self.samplesPerFrame),
            mBytesPerFrame: 0, mChannelsPerFrame: 2, mBitsPerChannel: 0, mReserved: 0)
        var created: AudioConverterRef?
        guard AudioConverterNew(&input, &output, &created) == noErr, let created else { return nil }
        var rate = bitrate
        if AudioConverterSetProperty(
            created, kAudioConverterEncodeBitRate,
            UInt32(MemoryLayout<UInt32>.size), &rate) != noErr
        {
            log("Opus encoder rejected \(bitrate) bps; using its default bitrate")
        }
        var maxPacket: UInt32 = 0
        var size = UInt32(MemoryLayout<UInt32>.size)
        if AudioConverterGetProperty(
            created, kAudioConverterPropertyMaximumOutputPacketSize,
            &size, &maxPacket) != noErr || maxPacket == 0
        {
            maxPacket = 1276
        }
        converter = created
        maxPacketSize = Int(maxPacket)
    }

    deinit {
        AudioConverterDispose(converter)
    }

    /// Queues samples and returns every complete Opus packet with its
    /// host-clock PTS in microseconds.
    func encode(_ samples: AudioSamples) -> [(ptsMicros: UInt64, packet: Data)] {
        let expected = fifoStartMicros + UInt64(fifo.count / 2) * 1_000_000 / UInt64(Self.sampleRate)
        // A capture gap (or the first buffer) restarts the timeline; a small
        // drift is absorbed so the packet clock stays continuous.
        if fifo.isEmpty || samples.ptsMicros > expected + 40_000 || samples.ptsMicros + 40_000 < expected {
            fifo.removeAll(keepingCapacity: true)
            fifoStartMicros = samples.ptsMicros
        }
        fifo.append(contentsOf: samples.interleaved)
        var packets: [(UInt64, Data)] = []
        let chunk = Self.samplesPerFrame * 2
        while fifo.count >= chunk {
            if let packet = encodeOne(fifo[0..<chunk]) {
                packets.append((fifoStartMicros, packet))
            }
            fifo.removeFirst(chunk)
            fifoStartMicros += Self.frameMicros
        }
        return packets
    }

    private func encodeOne(_ samples: ArraySlice<Float>) -> Data? {
        guard samples.count == Self.samplesPerFrame * 2 else { return nil }
        _ = UnsafeMutableBufferPointer(start: feed.buffer, count: samples.count).initialize(from: samples)
        feed.consumed = false
        var output = [UInt8](repeating: 0, count: maxPacketSize)
        var packetCount: UInt32 = 1
        var description = AudioStreamPacketDescription()
        let status = output.withUnsafeMutableBytes { raw -> OSStatus in
            var list = AudioBufferList(
                mNumberBuffers: 1,
                mBuffers: AudioBuffer(
                    mNumberChannels: 2, mDataByteSize: UInt32(raw.count), mData: raw.baseAddress))
            return AudioConverterFillComplexBuffer(
                converter,
                { _, ioPackets, ioData, _, user in
                    guard let user else {
                        ioPackets.pointee = 0
                        return kAudioConverterErr_UnspecifiedError
                    }
                    let feed = Unmanaged<Feed>.fromOpaque(user).takeUnretainedValue()
                    if feed.consumed {
                        // Exactly one 20 ms block per call; "no more data for now".
                        ioPackets.pointee = 0
                        return 1
                    }
                    feed.consumed = true
                    ioData.pointee.mNumberBuffers = 1
                    ioData.pointee.mBuffers.mNumberChannels = 2
                    ioData.pointee.mBuffers.mDataByteSize = UInt32(OpusEncoder.samplesPerFrame * 8)
                    ioData.pointee.mBuffers.mData = UnsafeMutableRawPointer(feed.buffer)
                    ioPackets.pointee = UInt32(OpusEncoder.samplesPerFrame)
                    return noErr
                }, Unmanaged.passUnretained(feed).toOpaque(), &packetCount, &list, &description)
        }
        guard packetCount == 1, description.mDataByteSize > 0,
            Int(description.mDataByteSize) <= output.count
        else {
            if status != noErr && status != 1 { log("Opus encode failed: \(status)") }
            return nil
        }
        let start = Int(description.mStartOffset)
        return Data(output[start..<(start + Int(description.mDataByteSize))])
    }
}
