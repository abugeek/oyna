import AVFoundation
import CoreMedia
import Foundation

@MainActor
final class VideoPresenter {
    let layer = AVSampleBufferDisplayLayer()
    private let synchronizer = AVSampleBufferRenderSynchronizer()
    private let receiver: AVSampleBufferVideoRenderer.Receiver
    private let clock: PlaybackClock
    private var timelineAnchorPtsUs: UInt64?
    private var started = false

    init(clock: PlaybackClock) {
        self.clock = clock
        layer.videoGravity = .resizeAspect
        layer.backgroundColor = CGColor(gray: 0, alpha: 1)
        receiver = synchronizer.sampleBufferReceiver(adding: layer.sampleBufferRenderer)
        synchronizer.setRate(0, time: .zero)
    }

    func display(_ frame: DecodedFrame) throws {
        var format: CMVideoFormatDescription?
        let status = CMVideoFormatDescriptionCreateForImageBuffer(allocator: kCFAllocatorDefault,
            imageBuffer: frame.image.buffer, formatDescriptionOut: &format)
        guard status == noErr, let format else { throw ClientError.video("Describe decoded frame", status) }
        let timing = CMSampleTimingInfo(duration: .invalid,
            presentationTimeStamp: CMTime(value: Int64(frame.ptsMicroseconds), timescale: 1_000_000),
            decodeTimeStamp: .invalid)
        let sample = try CMSampleBuffer(imageBuffer: frame.image.buffer, formatDescription: format, sampleTiming: timing)
        let anchorPts = clock.anchorIfNeeded(frame.ptsMicroseconds)
        if !started || anchorPts != timelineAnchorPtsUs {
            // Start the synchronizer slightly before the anchor so the first
            // frame is presented on the same schedule as the first audio
            // packet rather than instantly.
            let startPts = anchorPts > clock.startupDelayUs
                ? anchorPts - clock.startupDelayUs
                : 0
            synchronizer.setRate(1, time: CMTime(value: Int64(startPts), timescale: 1_000_000))
            timelineAnchorPtsUs = anchorPts
            started = true
        }
        let ready = CMReadySampleBuffer<CMSampleBuffer.DynamicContent>(unsafeBuffer: sample)
        switch receiver.enqueueImmediately(ready) {
        case .enqueued: break
        case .enqueuedWithDecodeFailures(let errors):
            throw ClientError.message("Video presentation failed: \(errors)")
        case .cancelledDueToFlush: break
        case .cancelledDueToFlushRequiredToResume(let error), .cancelledDueToError(let error):
            receiver.flush()
            throw error
        @unknown default: throw ClientError.message("Unknown video presentation result.")
        }
    }

    func reset() {
        receiver.flush()
        started = false
        timelineAnchorPtsUs = nil
    }
}
