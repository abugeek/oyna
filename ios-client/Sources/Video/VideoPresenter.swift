import CoreMedia
import CoreVideo
import Foundation
import Metal
import OynaRender
import QuartzCore
import UIKit

/// Draws decoded frames on a `CAMetalLayer`.
///
/// This used to be an `AVSampleBufferDisplayLayer` fed through an
/// `AVSampleBufferRenderSynchronizer`, which schedules frames by timestamp
/// before the display. R6 says the opposite: a decoded frame is shown as soon
/// as its decode completes, with no presentation queue and the latest frame
/// winning. The synchroniser also cost a `CMSampleBuffer` per frame and a
/// compositor pass; here the decoder's own IOSurface is wrapped as two Metal
/// textures and drawn once.
///
/// Audio is the clock. Video follows on arrival, which is what every
/// low-latency game stream does: a frame that is late is worse than a frame
/// that is early.
@MainActor
final class VideoPresenter {
    let layer = CAMetalLayer()
    private let presenter: MetalPresenter?
    /// Asks the panel for the stream's rate. Without it a ProMotion display
    /// sits at 60 Hz (plan 08-M4).
    private let cadence: DisplayCadence?
    /// The host PTS of the frame currently on screen, for the metrics overlay.
    private var shownPtsUs: UInt64?
    private var frames: UInt64 = 0
    private var dropped: UInt64 = 0
    private(set) var videoSize: CGSize = .zero
    var onVideoSizeChanged: ((CGSize) -> Void)?

    init() {
        layer.framebufferOnly = true
        layer.maximumDrawableCount = 2
        layer.allowsNextDrawableTimeout = false
        layer.isOpaque = true
        layer.backgroundColor = CGColor(gray: 0, alpha: 1)
        layer.contentsGravity = .resizeAspect
        do {
            presenter = try MetalPresenter()
            presenter?.attach(layer)
        } catch {
            presenter = nil
            DebugLog.write("video: no Metal presenter (\(error))")
        }
        cadence = DisplayCadence(layer: layer)
    }

    /// Asks the display for the stream's rate.
    ///
    /// `UIScreen.maximumFramesPerSecond` is 120 on ProMotion and 60 elsewhere,
    /// so a 120 fps session on a 60 Hz phone asks for 60 and says so rather
    /// than showing judder.
    func setFrameRate(_ fps: Int) {
        guard let cadence else { return }
        let maximum = Float(UIScreen.main.maximumFramesPerSecond)
        if !cadence.setFrameRate(fps, displayMaximum: maximum) {
            DebugLog.write("video: limited to \(Int(maximum)) fps by this display")
        }
        cadence.start()
    }

    /// What the display is doing, for the stats overlay.
    var cadenceReport: DisplayCadence.Report? { cadence?.report }

    /// Draws one decoded frame.
    func display(_ frame: DecodedFrame) throws {
        guard let presenter else { throw ClientError.message("No Metal device for video.") }
        let frameSize = CGSize(
            width: CVPixelBufferGetWidth(frame.image.buffer),
            height: CVPixelBufferGetHeight(frame.image.buffer)
        )
        if frameSize.width > 0, frameSize.height > 0, frameSize != videoSize {
            videoSize = frameSize
            onVideoSizeChanged?(frameSize)
        }
        // No drawable means the compositor has not released the previous frame
        // yet. That is the normal way to drop a frame when presenting on
        // arrival, not an error.
        guard presenter.present(pixelBuffer: frame.image.buffer, on: layer, matrix: frame.matrix) else {
            dropped += 1
            return
        }
        shownPtsUs = frame.ptsMicroseconds
        frames += 1
        if frames == 1 {
            DebugLog.write("video: first picture pts=\(frame.ptsMicroseconds)")
        }
    }

    /// Host PTS of the frame on screen.
    ///
    /// With present-on-arrival there is no schedule to interpolate along: the
    /// last frame handed to the layer is the one showing until the next
    /// arrives.
    func ptsOnScreen(now: CFTimeInterval) -> UInt64? {
        shownPtsUs
    }

    func reset() {
        shownPtsUs = nil
        videoSize = .zero
    }
}
