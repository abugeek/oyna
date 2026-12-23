import AVFoundation
import OynaStreamCore
#if os(iOS)
import CoreHaptics
#endif

/// What a Drop sounds and feels like. The sounds are made in Rust, so every
/// device plays the same ones.
@MainActor
final class DropFeel {
    private let engine = AVAudioEngine()
    private let hum = AVAudioPlayerNode()
    private let pitch = AVAudioUnitVarispeed()
    private var voices: [AVAudioPlayerNode] = []
    private var sounds: [DropCue: AVAudioPCMBuffer] = [:]
    private var humSound: AVAudioPCMBuffer?
    private var nextVoice = 0
    private var hears = false
    #if os(iOS)
    private var haptics: CHHapticEngine?
    #endif

    private static let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1)

    /// Sounds take a few milliseconds to make, so they are made off the screen's thread.
    func prepare(_ side: DropSide) async {
        let cues: [DropCue] = [.meet, .part, .send, .land, .saved, .back]
        let made = await Task.detached(priority: .userInitiated) {
            (cues.map { ($0, dropSound(cue: $0, side: side)) }, dropHum())
        }.value
        for (cue, samples) in made.0 { sounds[cue] = samples.flatMap(Self.buffer) }
        humSound = Self.buffer(made.1)
        start()
    }

    private func start() {
        guard let format = Self.format else { return }
        #if os(iOS)
        // Quiet with the silent switch, and beside whatever is playing. A
        // running screen session has chosen its own way already.
        let session = AVAudioSession.sharedInstance()
        if session.category == .soloAmbient { try? session.setCategory(.ambient) }
        if CHHapticEngine.capabilitiesForHardware().supportsHaptics {
            haptics = try? CHHapticEngine()
            haptics?.isAutoShutdownEnabled = true
        }
        #endif
        for node in [hum, pitch] as [AVAudioNode] { engine.attach(node) }
        engine.connect(hum, to: pitch, format: format)
        engine.connect(pitch, to: engine.mainMixerNode, format: format)
        voices = (0..<4).map { _ in AVAudioPlayerNode() }
        for voice in voices {
            engine.attach(voice)
            engine.connect(voice, to: engine.mainMixerNode, format: format)
        }
        hum.volume = 0
        do { try engine.start() } catch { return }
        hears = true
        if let humSound {
            hum.scheduleBuffer(humSound, at: nil, options: .loops)
            hum.play()
        }
    }

    func stop() {
        guard hears else { return }
        hears = false
        engine.stop()
    }

    func humming(_ volume: Float, rate: Float) {
        // A headset that comes or goes stops the engine.
        guard hears, engine.isRunning else { return }
        hum.volume = volume
        pitch.rate = rate
    }

    func play(_ cue: DropCue) {
        touch(cue)
        guard hears, let sound = sounds[cue] else { return }
        if !engine.isRunning, (try? engine.start()) == nil { return }
        let voice = voices[nextVoice]
        nextVoice = (nextVoice + 1) % voices.count
        voice.stop()
        voice.scheduleBuffer(sound, at: nil)
        voice.play()
    }

    private static func buffer(_ samples: Data) -> AVAudioPCMBuffer? {
        let count = samples.count / 2
        guard let format, let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)),
              let out = buffer.floatChannelData?[0] else { return nil }
        buffer.frameLength = AVAudioFrameCount(count)
        samples.withUnsafeBytes { bytes in
            for index in 0..<count {
                let sample = Int16(littleEndian: bytes.loadUnaligned(fromByteOffset: index * 2, as: Int16.self))
                out[index] = Float(sample) / 32_768
            }
        }
        return buffer
    }

    // MARK: Touch

    private func touch(_ cue: DropCue) {
        #if os(iOS)
        // Time, strength and sharpness of each tap; a length makes it a swell.
        let beats: [(at: Double, strength: Float, sharp: Float, length: Double)] = switch cue {
        case .tick: [(0, 0.35, 0.7, 0)]
        case .meet: [(0, 0.55, 0.6, 0), (0.02, 0.35, 0.15, 0.16), (0.07, 0.9, 0.35, 0)]
        case .part: [(0, 0.3, 0.2, 0)]
        case .grab: [(0, 0.45, 0.8, 0)]
        case .send: [(0, 0.8, 0.65, 0), (0.01, 0.4, 0.3, 0.12)]
        case .land: [(0, 1, 0.25, 0), (0.02, 0.5, 0.1, 0.18), (0.1, 0.4, 0.5, 0), (0.18, 0.3, 0.6, 0)]
        case .saved: [(0, 0.4, 0.9, 0)]
        case .back: [(0, 0.5, 0.2, 0), (0.09, 0.35, 0.2, 0)]
        }
        let events = beats.map { beat in
            CHHapticEvent(eventType: beat.length > 0 ? .hapticContinuous : .hapticTransient,
                          parameters: [CHHapticEventParameter(parameterID: .hapticIntensity, value: beat.strength),
                                       CHHapticEventParameter(parameterID: .hapticSharpness, value: beat.sharp)],
                          relativeTime: beat.at, duration: beat.length)
        }
        guard let haptics, let pattern = try? CHHapticPattern(events: events, parameters: []) else { return }
        try? haptics.start()
        try? haptics.makePlayer(with: pattern).start(atTime: CHHapticTimeImmediate)
        #endif
    }
}
