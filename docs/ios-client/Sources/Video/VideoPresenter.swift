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
    /// Set when the renderer needs to restart at the next frame's PTS instead
    /// of the session anchor. Re-anchoring at the session start after a decode
    /// error rewinds the media clock by the whole session and freezes the
    /// picture until it catches up.
    private var rebaseOnNextFrame = false
    /// Frames handed to the synchronizer, with the local time each is due.
    private var frameMarks: [(ptsUs: UInt64, target: CFTimeInterval)] = []

    init(clock: PlaybackClock) {
        self.clock = clock
        layer.videoGravity = .resizeAspect
        layer.backgroundColor = CGColor(gray: 0, alpha: 1)
        receiver = synchronizer.sampleBufferReceiver(adding: layer.sampleBufferRenderer)
        synchronizer.setRate(0, time: .zero)
    }

    func display(_ frame: DecodedFrame) throws {
        var format: CMVideoFormatDescription?
        let status = CMVideoFormatDescriptionCreateForImageBuffer(
            allocator: kCFAllocatorDefault,
            imageBuffer: frame.image.buffer, formatDescriptionOut: &format)
        guard status == noErr, let format else { throw ClientError.video("Describe decoded frame", status) }
        let timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: Int64(frame.ptsMicroseconds), timescale: 1_000_000),
            decodeTimeStamp: .invalid)
        let sample = try CMSampleBuffer(imageBuffer: frame.image.buffer, formatDescription: format, sampleTiming: timing)
        let anchorPts = clock.anchorIfNeeded(frame.ptsMicroseconds)
        let target = clock.targetLocalSeconds(frame.ptsMicroseconds)
        frameMarks.append((ptsUs: frame.ptsMicroseconds, target: target))
        if frameMarks.count > 16 {
            frameMarks.removeFirst(frameMarks.count - 16)
        }
        if layer.status == .failed || layer.requiresFlushToResumeDecoding {
            // A decode error leaves the layer failed and the synchronizer's
            // timeline stale; flush it and restart at the next frame.
            receiver.flush()
            layer.flushAndRemoveImage()
            started = false
            rebaseOnNextFrame = true
        }
        if !started || rebaseOnNextFrame || anchorPts != timelineAnchorPtsUs {
            // Start the synchronizer slightly before the anchor so the first
            // frame is presented on the same schedule as the first audio
            // packet rather than instantly. After a recovery, rebase on the
            // live frame instead of rewinding to the session start.
            let basePts = rebaseOnNextFrame ? frame.ptsMicroseconds : anchorPts
            let startPts =
                basePts > clock.startupDelayUs
                ? basePts - clock.startupDelayUs
                : 0
            synchronizer.setRate(1, time: CMTime(value: Int64(startPts), timescale: 1_000_000))
            timelineAnchorPtsUs = anchorPts
            started = true
            rebaseOnNextFrame = false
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

    /// Host PTS whose frame the synchronizer expects on screen at [now].
    ///
    /// Uses the scheduled presentation times rather than a decode callback: a
    /// frame stays visible until the next one is due, so its PTS advances with
    /// the clock inside its own slot.
    func ptsOnScreen(now: CFTimeInterval) -> UInt64? {
        guard let index = frameMarks.lastIndex(where: { $0.target <= now }) else { return nil }
        let shown = frameMarks[index]
        let elapsedUs = max(0, (now - shown.target) * 1_000_000)
        let next = index + 1 < frameMarks.count ? frameMarks[index + 1] : nil
        let advanceUs = next.map { min(elapsedUs, Double($0.ptsUs - shown.ptsUs)) } ?? elapsedUs
        return shown.ptsUs + UInt64(max(0, advanceUs))
    }

    func reset() {
        receiver.flush()
        layer.flushAndRemoveImage()
        started = false
        timelineAnchorPtsUs = nil
        frameMarks.removeAll()
        rebaseOnNextFrame = true
    }
}
