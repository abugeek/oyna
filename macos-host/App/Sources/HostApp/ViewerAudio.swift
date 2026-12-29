import AVFoundation
import Foundation

/// Plays the PCM the Rust viewer hands over.
///
/// The host sends 20 ms Opus packets; `crates/host-ffi` decodes them, so this
/// class only schedules interleaved 16-bit PCM. Keeping decode in the FFI
/// means the Mac viewer and the Windows viewer share one Opus implementation.
final class ViewerAudioPlayer: @unchecked Sendable {
    private let diagnose: @Sendable (String) -> Void
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private let queue = DispatchQueue(label: "dev.oyna.viewer.audio")
    private var format: AVAudioFormat?
    private var started = false
    private var packets: UInt64 = 0
    private var lastLog = Date.distantPast

    init(diagnose: @escaping @Sendable (String) -> Void) {
        self.diagnose = diagnose
        engine.attach(player)
    }

    func play(_ data: Data, sampleRate: UInt32, channels: UInt8) {
        queue.async { [weak self] in
            self?.playLocked(data, sampleRate: sampleRate, channels: channels)
        }
    }

    /// Ends the audio engine when the session window closes.
    func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            self.player.stop()
            self.engine.stop()
            self.started = false
        }
    }

    private func playLocked(_ data: Data, sampleRate: UInt32, channels: UInt8) {
        guard channels == 1 || channels == 2, sampleRate > 0 else { return }
        let format = self.format ?? AVAudioFormat(
            commonFormat: .pcmFormatInt16,
            sampleRate: Double(sampleRate),
            channels: AVAudioChannelCount(channels),
            interleaved: true
        )
        guard let format else { return }
        if self.format == nil {
            self.format = format
            engine.connect(player, to: engine.mainMixerNode, format: format)
        }
        if !started {
            do {
                try engine.start()
                player.play()
                started = true
                diagnose("viewer: audio started \(sampleRate) Hz \(channels) ch")
            } catch {
                diagnose("viewer: audio engine failed: \(error)")
                return
            }
        }

        let bytesPerFrame = Int(channels) * MemoryLayout<Int16>.size
        let frames = data.count / bytesPerFrame
        guard frames > 0,
              let buffer = AVAudioPCMBuffer(
                  pcmFormat: format,
                  frameCapacity: AVAudioFrameCount(frames)
              ),
              let destination = buffer.mutableAudioBufferList.pointee.mBuffers.mData
        else {
            return
        }
        buffer.frameLength = AVAudioFrameCount(frames)
        data.copyBytes(
            to: destination.assumingMemoryBound(to: UInt8.self),
            count: frames * bytesPerFrame
        )
        player.scheduleBuffer(buffer, completionHandler: nil)

        packets += 1
        let now = Date()
        if now.timeIntervalSince(lastLog) >= 2 {
            lastLog = now
            diagnose("viewer: audio packets=\(packets) \(sampleRate) Hz \(channels) ch")
        }
    }
}
