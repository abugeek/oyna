import AVFAudio
import AudioToolbox
import OrchardStreamCore

/// Whether AudioToolbox on this device can decode 48 kHz stereo Opus. The
/// client asks the host for Opus (control 21 value 2) only when this is true.
enum OpusSupport {
    static let isAvailable: Bool =
        OpusDecoder.makeConverter(
            sampleRate: 48_000, channels: 2, output: OpusDecoder.outputFormat(sampleRate: 48_000, channels: 2)) != nil
}

/// Decodes one Opus packet at a time with AVAudioConverter.
///
/// Packets arrive in sequence order (TCP, or the Rust jitter buffer for
/// OPV2). A lost packet is never decoded: its PTS gap becomes silence in
/// `AudioPlayback`, and `lostBefore` on the next packet counts as a drop.
@MainActor
final class OpusDecoder {
    /// 120 ms at 48 kHz, the longest Opus packet.
    private static let maxFramesPerPacket: AVAudioFrameCount = 5_760
    private var converter: AVAudioConverter?
    private var inputFormat: AVAudioFormat?
    private var output: AVAudioFormat?
    private(set) var decoded = 0
    private(set) var errors = 0

    /// Float32 non-interleaved, the format `AudioPlayback` connects the player with.
    nonisolated static func outputFormat(sampleRate: UInt32, channels: UInt8) -> AVAudioFormat? {
        AVAudioFormat(
            commonFormat: .pcmFormatFloat32, sampleRate: Double(sampleRate),
            channels: AVAudioChannelCount(channels), interleaved: false)
    }

    nonisolated static func opusFormat(sampleRate: UInt32, channels: UInt8) -> AVAudioFormat? {
        var description = AudioStreamBasicDescription(
            mSampleRate: Double(sampleRate), mFormatID: kAudioFormatOpus, mFormatFlags: 0,
            mBytesPerPacket: 0, mFramesPerPacket: sampleRate / 50, mBytesPerFrame: 0,
            mChannelsPerFrame: UInt32(channels), mBitsPerChannel: 0, mReserved: 0)
        return AVAudioFormat(streamDescription: &description)
    }

    nonisolated static func makeConverter(sampleRate: UInt32, channels: UInt8, output: AVAudioFormat?) -> AVAudioConverter? {
        guard let output, let input = opusFormat(sampleRate: sampleRate, channels: channels),
            let converter = AVAudioConverter(from: input, to: output)
        else { return nil }
        // The host encoder's lookahead is compensated in the PTS instead of
        // trimming decoded samples, so every packet yields a whole frame.
        converter.primeMethod = .none
        return converter
    }

    /// Decodes `frame` into `format`. Returns nil when the decoder produced
    /// no samples for this packet; throws when the packet was rejected.
    func decode(_ frame: OpusFrame, into format: AVAudioFormat) throws -> AVAudioPCMBuffer? {
        guard !frame.data.isEmpty, frame.data.count <= OpusAudioPacket.maxPacketBytes else {
            errors += 1
            throw ClientError.message("Opus packet length \(frame.data.count) is invalid.")
        }
        if converter == nil || output !== format || inputFormat?.sampleRate != Double(frame.sampleRate)
            || inputFormat?.channelCount != AVAudioChannelCount(frame.channels)
        {
            guard let created = Self.makeConverter(sampleRate: frame.sampleRate, channels: frame.channels, output: format) else {
                errors += 1
                throw ClientError.message("This device cannot decode Opus audio.")
            }
            converter = created
            inputFormat = created.inputFormat
            output = format
        }
        guard let converter, let inputFormat else { return nil }
        let packet = AVAudioCompressedBuffer(
            format: inputFormat, packetCapacity: 1,
            maximumPacketSize: frame.data.count)
        frame.data.withUnsafeBytes { bytes in
            if let base = bytes.baseAddress { packet.data.copyMemory(from: base, byteCount: bytes.count) }
        }
        packet.byteLength = UInt32(frame.data.count)
        packet.packetCount = 1
        packet.packetDescriptions?.pointee = AudioStreamPacketDescription(
            mStartOffset: 0, mVariableFramesInPacket: 0, mDataByteSize: UInt32(frame.data.count))
        guard let pcm = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: Self.maxFramesPerPacket) else {
            throw ClientError.message("Could not allocate decoded audio.")
        }
        let feed = PacketFeed(packet)
        var failure: NSError?
        let status = converter.convert(to: pcm, error: &failure) { _, inputStatus in
            guard let next = feed.take() else {
                inputStatus.pointee = .noDataNow
                return nil
            }
            inputStatus.pointee = .haveData
            return next
        }
        switch status {
        case .haveData, .inputRanDry:
            guard pcm.frameLength > 0 else { return nil }
            decoded += 1
            return pcm
        case .endOfStream, .error:
            errors += 1
            converter.reset()
            throw failure ?? ClientError.message("Opus decode failed.")
        @unknown default:
            errors += 1
            converter.reset()
            throw ClientError.message("Opus decode failed.")
        }
    }

    func reset() {
        converter = nil
        inputFormat = nil
        output = nil
    }
}

/// Hands the converter exactly one packet. `convert(to:error:withInputFrom:)`
/// calls its input block synchronously, so this never crosses threads.
private final class PacketFeed: @unchecked Sendable {
    private var packet: AVAudioCompressedBuffer?
    init(_ packet: AVAudioCompressedBuffer) { self.packet = packet }
    func take() -> AVAudioCompressedBuffer? {
        defer { packet = nil }
        return packet
    }
}
