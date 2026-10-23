import AVFAudio
import OrchardStreamCore
import Observation

@MainActor @Observable
final class AudioPlayback {
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private var queuedFrames = 0
    private var generation = 0
    private(set) var playedBuffers = 0
    private(set) var droppedBuffers = 0
    private var format: AVAudioFormat?
    private var lease: UUID?
    private var activation: Task<Void, Error>?
    var enabled = true

    init() { engine.attach(player) }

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
        if queuedFrames + packet.frameCount > Int(packet.sampleRate) * 3 / 20 {
            generation += 1
            player.stop()
            try player.playAudio()
            queuedFrames = 0
            droppedBuffers += 1
        }
        queuedFrames += packet.frameCount
        let id = generation
        let count = packet.frameCount
        player.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            Task { @MainActor in
                guard let self, self.generation == id else { return }
                self.queuedFrames = max(0, self.queuedFrames - count)
                self.playedBuffers += 1
            }
        }
    }

    func stop() {
        generation += 1
        player.stop()
        engine.stop()
        queuedFrames = 0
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
}
