import AVFAudio
import OrchardStreamCore
import Observation
import QuartzCore

@MainActor @Observable
final class AudioPlayback {
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private let clock: PlaybackClock
    private var generation = 0
    private(set) var playedBuffers = 0
    private(set) var droppedBuffers = 0
    private var format: AVAudioFormat?
    private var lease: UUID?
    private var activation: Task<Void, Error>?
    private var writeEndLocal: CFTimeInterval?
    var enabled = true

    init(clock: PlaybackClock) {
        self.clock = clock
        engine.attach(player)
    }

    func play(_ packet: AudioPacket) async throws {
        guard enabled else { return }
        if !engine.isRunning || format?.sampleRate != Double(packet.sampleRate) || format?.channelCount != UInt32(packet.channels) {
            stop()
            let id = UUID()
            let playbackGeneration = generation
            lease = id
            let activation = Task { @concurrent in try await AudioSessionController.shared.acquire(id) }
            self.activation = activation
            try await activation.value
            guard generation == playbackGeneration, enabled else { return }
            guard let format = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Double(packet.sampleRate),
                channels: UInt32(packet.channels), interleaved: false) else { throw ClientError.message("Unsupported audio output format.") }
            self.format = format
            try engine.connectNode(player, to: engine.mainMixerNode, format: format)
            try engine.start()
            try player.playAudio()
            writeEndLocal = nil
        }
        guard let format, let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(packet.frameCount)),
              let planes = buffer.floatChannelData else { throw ClientError.message("Could not allocate audio output.") }
        buffer.frameLength = UInt32(packet.frameCount)
        packet.pcm.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            for frame in 0..<packet.frameCount {
                for channel in 0..<Int(packet.channels) {
                    let offset = (frame * Int(packet.channels) + channel) * 2
                    let sample = Int16(bitPattern: UInt16(bytes[offset]) | UInt16(bytes[offset + 1]) << 8)
                    planes[channel][frame] = Float(sample) / 32768
                }
            }
        }
        let target = clock.targetLocalSeconds(packet.ptsMicroseconds)
        let now = CACurrentMediaTime()
        let duration = Double(packet.frameCount) / Double(packet.sampleRate)
        if target < now - 0.080 || target - now > 0.300 {
            droppedBuffers += 1
            return
        }
        var end: CFTimeInterval
        if let current = writeEndLocal {
            if target < current - 0.080 {
                droppedBuffers += 1
                return
            }
            if target > current + 0.005 {
                if target - current > 1.0 {
                    // A long gap means the playout timeline moved; restart the
                    // player so it does not render seconds of silence.
                    generation += 1
                    player.stop()
                    try player.playAudio()
                    let start = CACurrentMediaTime() + Self.outputLatency
                    if target > start {
                        _ = scheduleSilence(target - start, format: format)
                    }
                    end = max(target, start)
                } else {
                    _ = scheduleSilence(target - current, format: format)
                    end = target
                }
            } else {
                end = max(current, target)
            }
        } else {
            let start = now + Self.outputLatency
            if target > start + 0.005 {
                _ = scheduleSilence(target - start, format: format)
                end = target
            } else {
                end = max(target, start)
            }
        }
        if end - now > 0.300 {
            droppedBuffers += 1
            return
        }
        writeEndLocal = end + duration
        let id = generation
        player.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            Task { @MainActor in
                guard let self, self.generation == id else { return }
                self.playedBuffers += 1
            }
        }
    }

    private func scheduleSilence(_ duration: TimeInterval, format: AVAudioFormat) -> Bool {
        let frames = AVAudioFrameCount(max(0, duration * format.sampleRate).rounded())
        guard frames > 0 else { return true }
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames),
              let planes = buffer.floatChannelData else { return false }
        buffer.frameLength = frames
        for channel in 0..<Int(format.channelCount) {
            planes[channel].initialize(repeating: 0, count: Int(frames))
        }
        player.scheduleBuffer(buffer)
        return true
    }

    func stop() {
        generation += 1
        player.stop()
        engine.stop()
        writeEndLocal = nil
        if let lease {
            let activation = activation
            self.lease = nil
            self.activation = nil
            Task { @concurrent in
                if let activation { _ = await activation.result }
                await AudioSessionController.shared.release(lease)
            }
        }
    }

    private static let outputLatency: TimeInterval = 0.020
}
