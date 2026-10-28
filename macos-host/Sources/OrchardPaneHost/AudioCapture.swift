import AudioToolbox
import CoreMedia
import Foundation
import OrchardStreamCore

/// 48 kHz stereo float samples from one ScreenCaptureKit audio buffer.
struct AudioSamples {
    /// Host-clock PTS of the first sample, in microseconds.
    let ptsMicros: UInt64
    /// Interleaved L/R samples in [-1, 1].
    let interleaved: [Float]
    var frames: Int { interleaved.count / 2 }
}

enum AudioCapture {
    static func samples(_ sample: CMSampleBuffer) -> AudioSamples? {
        guard let description = CMSampleBufferGetFormatDescription(sample),
            let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee,
            asbd.mFormatID == kAudioFormatLinearPCM, asbd.mBitsPerChannel == 32,
            asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0,
            asbd.mSampleRate == 48_000, asbd.mChannelsPerFrame == 2
        else { return nil }
        let frames = CMSampleBufferGetNumSamples(sample)
        guard frames > 0, frames <= 9600 else { return nil }
        let buffers = AudioBufferList.allocate(maximumBuffers: 2)
        defer { buffers.unsafeMutablePointer.deallocate() }
        var block: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample,
            bufferListSizeNeededOut: nil, bufferListOut: buffers.unsafeMutablePointer,
            bufferListSize: MemoryLayout<AudioBufferList>.size + MemoryLayout<AudioBuffer>.size,
            blockBufferAllocator: kCFAllocatorDefault, blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: 0, blockBufferOut: &block)
        guard status == noErr else { return nil }
        let planar = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        guard buffers.count >= (planar ? 2 : 1) else { return nil }
        var interleaved = [Float](repeating: 0, count: frames * 2)
        for frame in 0..<frames {
            for channel in 0..<2 {
                let buffer = buffers[planar ? channel : 0]
                let index = planar ? frame : frame * 2 + channel
                guard let pointer = buffer.mData?.assumingMemoryBound(to: Float.self), (index + 1) * 4 <= buffer.mDataByteSize else {
                    return nil
                }
                interleaved[frame * 2 + channel] = pointer[index].isFinite ? min(1, max(-1, pointer[index])) : 0
            }
        }
        let seconds = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample))
        return AudioSamples(
            ptsMicros: seconds.isFinite && seconds >= 0 ? UInt64(seconds * 1_000_000) : 0,
            interleaved: interleaved)
    }

    /// OPV1 type 13 PCM payload (encoding 1). Returns nil for a body the
    /// shared encoder would reject, so an empty buffer is never sent (D-14).
    static func pcmPayload(_ samples: AudioSamples, ptsMicros: UInt64) -> Data? {
        var pcm = Data(capacity: samples.interleaved.count * 2)
        for value in samples.interleaved {
            let clamped = min(1.0, max(-1.0, value))
            let scaled = (clamped * 32767.0).rounded()
            var sample = Int16(clamped < 0 ? max(-32768.0, scaled) : min(32767.0, scaled)).littleEndian
            withUnsafeBytes(of: &sample) { pcm.append(contentsOf: $0) }
        }
        return OPV1Audio.pcmPayload(
            ptsMicroseconds: ptsMicros, sampleRate: 48_000, channels: 2, pcm: pcm)
    }
}
