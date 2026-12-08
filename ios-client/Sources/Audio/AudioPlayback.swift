import AVFAudio
import OynaStreamCore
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
    /// Why buffers were dropped; exposed for diagnostics.
    private(set) var droppedLate = 0
    private(set) var droppedEarly = 0
    private(set) var droppedQueueAhead = 0
    private(set) var silenceInsertions = 0
    private(set) var timelineRestarts = 0
    private var format: AVAudioFormat?
    private var lease: UUID?
    private var activation: Task<Void, Error>?
    private var writeEndLocal: CFTimeInterval?
    private var consecutiveEarlyDrops = 0
    private var consecutiveLateDrops = 0
    var enabled = true

    func resetCounters() {
        playedBuffers = 0
        droppedBuffers = 0
        droppedLate = 0
        droppedEarly = 0
        droppedQueueAhead = 0
        silenceInsertions = 0
        timelineRestarts = 0
        lostFrames = 0
        consecutiveEarlyDrops = 0
        consecutiveLateDrops = 0
    }

    init(clock: PlaybackClock) {
        self.clock = clock
        engine.attach(player)
    }

    /// Opus frames lost on the network (`lostBefore`); included in `droppedBuffers`.
    private(set) var lostFrames = 0
    private let opus = OpusDecoder()
    var opusDecoded: Int { opus.decoded }
    var opusErrors: Int { opus.errors }

    /// One scheduled buffer mapped onto the player node's sample timeline.
    private struct FrameMark {
        let startFrame: AVAudioFramePosition
        let endFrame: AVAudioFramePosition
        /// Host PTS of the first frame, or nil for inserted silence.
        let ptsMicroseconds: UInt64?
    }

    /// Buffers scheduled since the node started, in scheduling order. They are
    /// contiguous, so the mark covering a sample time is the last one that
    /// starts at or before it.
    private var marks: [FrameMark] = []
    private var nextFrame: AVAudioFramePosition = 0

    struct SyncSample {
        /// Host PTS audible at the hardware output at the sample instant.
        let ptsMicroseconds: UInt64
        let outputLatencySeconds: Double
        let ioBufferSeconds: Double
        /// Audio rendered but not yet played, in milliseconds.
        let queuedMilliseconds: Double
    }

    /// Maps the player node's render position back to the host PTS that is
    /// audible now, including the hardware output latency.
    func syncSample() -> SyncSample? {
        guard let format, player.isPlaying,
              let renderTime = player.lastRenderTime,
              let playerTime = player.playerTime(forNodeTime: renderTime) else { return nil }
        let rate = format.sampleRate
        guard rate > 0 else { return nil }
        let session = AVAudioSession.sharedInstance()
        let hardwareLatency = max(engine.outputNode.presentationLatency, session.outputLatency)
        let audibleSample = Double(playerTime.sampleTime) - hardwareLatency * rate
        guard audibleSample >= 0, audibleSample < Double(nextFrame),
              let mark = marks.last(where: { Double($0.startFrame) <= audibleSample }),
              let pts = mark.ptsMicroseconds else { return nil }
        let framesIn = max(0, audibleSample - Double(mark.startFrame))
        let ptsUs = pts + UInt64(framesIn / rate * 1_000_000)
        let queued = Double(nextFrame - playerTime.sampleTime) / rate * 1000
        return SyncSample(
            ptsMicroseconds: ptsUs,
            outputLatencySeconds: hardwareLatency,
            ioBufferSeconds: session.ioBufferDuration,
            queuedMilliseconds: max(0, queued))
    }

    private func markScheduled(frames: AVAudioFrameCount, ptsMicroseconds: UInt64?) {
        let start = nextFrame
        let end = start + AVAudioFramePosition(frames)
        nextFrame = end
        guard frames > 0 else { return }
        marks.append(FrameMark(startFrame: start, endFrame: end, ptsMicroseconds: ptsMicroseconds))
        if marks.count > 512 {
            marks.removeFirst(marks.count - 512)
        }
    }

    func play(_ audio: ReceivedAudio) async throws {
        guard enabled else { return }
        switch audio {
        case .pcm(let packet):
            guard let format = try await prepare(sampleRate: packet.sampleRate, channels: packet.channels) else { return }
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(packet.frameCount)),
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
            try schedule(buffer, ptsMicroseconds: packet.ptsMicroseconds, format: format)
        case .opus(let frame):
            if frame.lostBefore > 0 {
                lostFrames += Int(frame.lostBefore)
                droppedBuffers += Int(frame.lostBefore)
            }
            guard let format = try await prepare(sampleRate: frame.sampleRate, channels: frame.channels) else { return }
            let buffer: AVAudioPCMBuffer
            do {
                guard let decoded = try opus.decode(frame, into: format) else { return }
                buffer = decoded
            } catch {
                // One bad packet is a gap, not a reason to stop audio.
                droppedBuffers += 1
                return
            }
            // Decoding keeps the encoder's lookahead, so output trails the
            // input by 6.5 ms; shift it back onto the video timeline.
            let pts = frame.ptsMicroseconds > Self.opusLookaheadMicroseconds
                ? frame.ptsMicroseconds - Self.opusLookaheadMicroseconds : 0
            try schedule(buffer, ptsMicroseconds: pts, format: format)
        }
    }

    /// Starts the engine for this format. Returns nil when playback was
    /// stopped or disabled while the audio session was activating.
    private func prepare(sampleRate: UInt32, channels: UInt8) async throws -> AVAudioFormat? {
        if engine.isRunning, player.isPlaying, let format, format.sampleRate == Double(sampleRate), format.channelCount == UInt32(channels) {
            return format
        }
        stop()
        let id = UUID()
        let playbackGeneration = generation
        lease = id
        let activation = Task { @concurrent in try await AudioSessionController.shared.acquire(id) }
        self.activation = activation
        try await activation.value
        guard generation == playbackGeneration, enabled else { return nil }
        guard let format = OpusDecoder.outputFormat(sampleRate: sampleRate, channels: channels) else {
            throw ClientError.message("Unsupported audio output format.")
        }
        self.format = format
        opus.reset()
        try engine.connectNode(player, to: engine.mainMixerNode, format: format)
        try engine.start()
        marks.removeAll(keepingCapacity: true)
        nextFrame = 0
        try player.playAudio()
        writeEndLocal = nil
        return format
    }

    private func restartPlayer() throws {
        generation += 1
        timelineRestarts += 1
        player.stop()
        marks.removeAll(keepingCapacity: true)
        nextFrame = 0
        writeEndLocal = nil
        try player.playAudio()
    }

    private func schedule(_ buffer: AVAudioPCMBuffer, ptsMicroseconds: UInt64, format: AVAudioFormat) throws {
        let now = CACurrentMediaTime()
        let duration = Double(buffer.frameLength) / format.sampleRate
        // The packet's own duration is the frame duration the host is sending:
        // 20 ms in desk mode, 10 ms in game mode (plan 12 M2).
        clock.observeAudio(
            ptsUs: ptsMicroseconds,
            received: now,
            frameDurationUs: UInt32(max(duration * 1_000_000, 1)))
        var target = clock.targetLocalSeconds(ptsMicroseconds, now: now)
        let queued = max(0, (writeEndLocal ?? now) - now)

        if target < now - 0.080 {
            if queued <= 0.025 || consecutiveLateDrops >= 3 {
                clock.reanchor(ptsMicroseconds, now: now)
                target = clock.targetLocalSeconds(ptsMicroseconds, now: now)
                consecutiveLateDrops = 0
            } else {
                consecutiveLateDrops += 1
                droppedLate += 1
                droppedBuffers += 1
                return
            }
        }
        if target - now > 0.300 {
            if queued <= 0.025 || consecutiveEarlyDrops >= 2 {
                clock.reanchor(ptsMicroseconds, now: now)
                target = clock.targetLocalSeconds(ptsMicroseconds, now: now)
                consecutiveEarlyDrops = 0
                if queued > 0.120 {
                    try restartPlayer()
                }
            } else {
                consecutiveEarlyDrops += 1
                droppedEarly += 1
                droppedBuffers += 1
                return
            }
        }
        consecutiveEarlyDrops = 0
        consecutiveLateDrops = 0
        var end: CFTimeInterval
        if let current = writeEndLocal, current >= now {
            // Playout queue has accumulated excess latency ahead of the presentation timeline.
            // Only drop when actual queued audio exceeds the latency cap so minor clock skew
            // does not cause periodic pops.
            if current - now > 0.080 && current > target + 0.045 {
                droppedQueueAhead += 1
                droppedBuffers += 1
                return
            }
            if target < current - 0.080 {
                droppedLate += 1
                droppedBuffers += 1
                return
            }
            // Only insert silence if there is a substantial missing gap (> 45 ms, over two 20 ms frames).
            // Sub-frame jitter and clock skew play contiguously while the anchor gently slews.
            if target > current + 0.045 {
                if target - current > 0.250 {
                    // Timeline moved significantly; restart the player node cleanly.
                    try restartPlayer()
                    let start = now + Self.schedulingMargin
                    if target > start {
                        _ = scheduleSilence(target - start, format: format)
                    }
                    end = max(target, start)
                } else {
                    silenceInsertions += 1
                    _ = scheduleSilence(target - current, format: format)
                    end = target
                }
            } else {
                let drift = current - target
                if abs(drift) <= 0.045 {
                    clock.slewAnchor(deltaSeconds: drift * 0.08)
                }
                end = current
            }
        } else {
            // First buffer, or the player underran (current < now).
            // Resume at the live edge plus a scheduling margin. Hardware output
            // latency is not added: the player renders at the scheduled time and
            // the device delays it afterwards, so adding it here would push audio
            // behind video by the full Bluetooth latency.
            let start = now + Self.schedulingMargin
            if target > start + 0.025 {
                silenceInsertions += 1
                _ = scheduleSilence(target - start, format: format)
                end = target
            } else {
                end = max(target, start)
            }
        }
        if end - now > 0.300 {
            if consecutiveEarlyDrops < 2 {
                consecutiveEarlyDrops += 1
                droppedEarly += 1
                droppedBuffers += 1
                return
            }
            clock.reanchor(ptsMicroseconds, now: now)
            try restartPlayer()
            consecutiveEarlyDrops = 0
            end = now + Self.schedulingMargin
        }
        writeEndLocal = end + duration
        let id = generation
        markScheduled(frames: buffer.frameLength, ptsMicroseconds: ptsMicroseconds)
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
        markScheduled(frames: frames, ptsMicroseconds: nil)
        player.scheduleBuffer(buffer)
        return true
    }

    func stop() {
        generation += 1
        player.stop()
        engine.stop()
        marks.removeAll(keepingCapacity: true)
        nextFrame = 0
        writeEndLocal = nil
        consecutiveEarlyDrops = 0
        consecutiveLateDrops = 0
        clock.reset()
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

    /// Earliest render time ahead of now that a newly started buffer can use.
    private static let schedulingMargin: TimeInterval = 0.010
    private static let opusLookaheadMicroseconds: UInt64 = 6_500
}
