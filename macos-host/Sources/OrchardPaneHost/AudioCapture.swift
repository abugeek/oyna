import AudioToolbox
import CoreMedia
import Foundation

enum AudioCapture {
    static func encode(_ sample: CMSampleBuffer) -> Data? {
        guard let description = CMSampleBufferGetFormatDescription(sample),
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee,
              asbd.mFormatID == kAudioFormatLinearPCM, asbd.mBitsPerChannel == 32,
              asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0,
              asbd.mSampleRate == 48_000, asbd.mChannelsPerFrame == 2 else { return nil }
        let frames = CMSampleBufferGetNumSamples(sample)
        guard frames > 0, frames <= 9600 else { return nil }
        let buffers = AudioBufferList.allocate(maximumBuffers: 2)
        defer { buffers.unsafeMutablePointer.deallocate() }
        var block: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sample,
            bufferListSizeNeededOut: nil, bufferListOut: buffers.unsafeMutablePointer,
            bufferListSize: MemoryLayout<AudioBufferList>.size + MemoryLayout<AudioBuffer>.size,
            blockBufferAllocator: kCFAllocatorDefault, blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: 0, blockBufferOut: &block)
        guard status == noErr else { return nil }
        let planar = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        guard buffers.count >= (planar ? 2 : 1) else { return nil }
        var pcm = Data(capacity: frames * 4)
        for frame in 0..<frames {
            for channel in 0..<2 {
                let buffer = buffers[planar ? channel : 0]
                let index = planar ? frame : frame * 2 + channel
                guard let pointer = buffer.mData?.assumingMemoryBound(to: Float.self), (index + 1) * 4 <= buffer.mDataByteSize else { return nil }
                let value = pointer[index].isFinite ? min(1, max(-1, pointer[index])) : 0
                var sample = Int16(value * 32767).littleEndian
                withUnsafeBytes(of: &sample) { pcm.append(contentsOf: $0) }
            }
        }
        var writer = ByteWriter()
        let seconds = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample))
        writer.u64(seconds.isFinite && seconds >= 0 ? UInt64(seconds * 1_000_000) : 0)
        writer.u32(48_000)
        writer.u8(2)
        writer.u8(1)
        writer.u16(0)
        writer.append(pcm)
        return writer.data
    }
}
