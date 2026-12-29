import CoreMedia
import CoreVideo
import Foundation
import Metal
import OynaRender
import QuartzCore
import Synchronization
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
    let snapshot = PictureSnapshot()
    let layer = CAMetalLayer()
    /// Draws off the main actor: waiting for a drawable must not hold up decode.
    private let drawing: LatestFrameQueue<DecodedFrame>?
    /// Asks the panel for the stream's rate. Without it a ProMotion display
    /// sits at 60 Hz (plan 08-M4).
    private let cadence: DisplayCadence?
    /// The host PTS of the frame currently on screen, for the metrics overlay.
    private let shownPtsUs = SharedPts()
    private(set) var videoSize: CGSize = .zero
    var onVideoSizeChanged: ((CGSize) -> Void)?

    init() {
        layer.framebufferOnly = true
        layer.isOpaque = true
        layer.backgroundColor = CGColor(gray: 0, alpha: 1)
        layer.contentsGravity = .resizeAspect
        do {
            // Used only on the drawing queue once attached.
            nonisolated(unsafe) let presenter = try MetalPresenter()
            presenter.attach(layer)
            nonisolated(unsafe) let layer = layer
            let shown = shownPtsUs
            let snapshot = self.snapshot
            drawing = LatestFrameQueue { frame, retry in
                let handler: (@Sendable (CFTimeInterval) -> Void)? = frame.startup.map { trace in
                    { @Sendable time in
                        if time <= 0, trace.pending { retry?() }
                        if let line = trace.finish(.metal, at: time) { DebugLog.write(line) }
                    }
                }
                guard presenter.present(pixelBuffer: frame.image.buffer, on: layer, matrix: frame.matrix,
                                        onPresented: handler) else {
                    retry?()
                    return
                }
                #if targetEnvironment(simulator)
                // The simulator SDK has no drawable presentation callback.
                if let line = frame.startup?.finish(.simulator, at: CACurrentMediaTime()) { DebugLog.write(line) }
                #endif
                snapshot.update(frame.image.buffer)
                let isFirst = shown.value.withLock { value in
                    defer { value = frame.ptsMicroseconds }
                    return value == nil
                }
                if isFirst { DebugLog.write("video: first picture pts=\(frame.ptsMicroseconds)") }
            }
        } catch {
            drawing = nil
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

    /// Shows one decoded frame, or a newer one if the display is still busy.
    func display(_ frame: DecodedFrame) throws {
        guard let drawing else { throw ClientError.message("No Metal device for video.") }
        let frameSize = CGSize(
            width: CVPixelBufferGetWidth(frame.image.buffer),
            height: CVPixelBufferGetHeight(frame.image.buffer)
        )
        prepareSize(frameSize)
        drawing.submit(frame, retries: frame.startup?.pending == true ? 3 : 0)
    }

    /// Layout can proceed as soon as the host acknowledges the stream.
    /// The decoded size still wins if the codec reports a crop or rotation.
    func prepareSize(_ size: CGSize) {
        guard size.width > 0, size.height > 0, size != videoSize else { return }
        videoSize = size
        onVideoSizeChanged?(size)
    }

    /// Host PTS of the frame on screen.
    ///
    /// With present-on-arrival there is no schedule to interpolate along: the
    /// last frame handed to the layer is the one showing until the next
    /// arrives.
    func ptsOnScreen(now: CFTimeInterval) -> UInt64? {
        shownPtsUs.value.withLock { $0 }
    }

    func reset() {
        drawing?.clear()
        snapshot.update(nil)
        shownPtsUs.value.withLock { $0 = nil }
        videoSize = .zero
    }
}

/// The PTS on screen, written by the drawing queue and read by the main actor.
private final class SharedPts: Sendable {
    let value = Mutex<UInt64?>(nil)
}
