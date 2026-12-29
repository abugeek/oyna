import Foundation
import Dispatch
import ScreenCaptureKit
import CoreMedia
import CoreVideo
import CoreGraphics

/// Keep only the main display descriptor. ScreenCaptureKit still checks
/// permission on every capture. Never keep windows, filters or pixels here.
private final class MainDisplayLookup: @unchecked Sendable {
    static let shared = MainDisplayLookup()
    private let lock = NSLock()
    private var generation: UInt64 = 0
    private var cached: SCDisplay?
    private let observesChanges: Bool

    private init() {
        observesChanges = CGDisplayRegisterReconfigurationCallback({ _, _, _ in
            MainDisplayLookup.shared.invalidate()
        }, nil) == .success
    }

    private func invalidate() {
        lock.withLock {
            generation &+= 1
            cached = nil
        }
    }

    func resolve() async throws -> SCDisplay? {
        let (epoch, display) = lock.withLock { (generation, cached) }
        if let display, display.displayID == CGMainDisplayID() { return display }
        let displays = try await ScreenCapturer.availableDisplays()
        guard let main = displays.first(where: { CGDisplayIsMain($0.displayID) != 0 }) else {
            return displays.first
        }
        lock.withLock {
            if observesChanges && generation == epoch { cached = main }
        }
        return main
    }
}

public final class ScreenCapturer: NSObject, SCStreamOutput, SCStreamDelegate {
    private var stream: SCStream?
    private var configuration: SCStreamConfiguration?
    private let sampleQueue = DispatchQueue(label: "oyna.capture", qos: .userInteractive)

    /// Fires only for a fresh complete image, never a cached or idle frame.
    var onFirstComplete: (() -> Void)?
    public var onFrame: ((CVPixelBuffer, CMTime) -> Void)?
    var onError: ((String) -> Void)?
    var onAudio: ((AudioSamples) -> Void)?

    private(set) var display: SCDisplay?
    private(set) var pointSize: CGSize = .zero
    private(set) var pixelSize: CGSize = .zero

    private var loggedFormat = false
    /// Capture health: a stream that goes quiet while the screen changes is the
    /// one failure the client cannot see from its own side.
    private var lastCompleteNs: UInt64 = 0
    private var nonCompleteFrames = 0
    /// ScreenCaptureKit only calls back when the screen changes. A keyframe
    /// request on a still desktop would therefore wait for the next mouse move,
    /// which is exactly the "frozen until I touch it" report. Ask for one idle
    /// frame to be forwarded so the encoder can produce an IDR immediately.
    private let forceLock = NSLock()
    private var forwardOneIdleFrame = false
    /// The newest complete frame, so a forced keyframe can be produced while
    /// the desktop is still (idle samples usually carry no pixels).
    private var lastCompleteBuffer: CVPixelBuffer?
    private var lastCompletePts: CMTime = .zero

    public func configure(display: SCDisplay) {
        self.display = display
        pointSize = CGDisplayBounds(display.displayID).size
        pixelSize = CGSize(width: CGDisplayPixelsWide(display.displayID),
                           height: CGDisplayPixelsHigh(display.displayID))
        log("display \(display.displayID): \(Int(pointSize.width))x\(Int(pointSize.height)) pt, \(Int(pixelSize.width))x\(Int(pixelSize.height)) px")
    }

    public static func availableDisplays() async throws -> [SCDisplay] {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        return content.displays
    }

    public static func mainDisplay() async throws -> SCDisplay? {
        try await MainDisplayLookup.shared.resolve()
    }

    public func start(width: Int, height: Int, fps: Int, showCursor: Bool) async throws {
        guard let display else { throw HostError.capture("no display selected") }

        let configuration = SCStreamConfiguration()
        configuration.width = width
        configuration.height = height
        // Without this ScreenCaptureKit CROPS a 4K/Retina display to the
        // configured size instead of scaling it, which shows only the top-left
        // corner of the Mac's screen. Aspect ratio is preserved by default.
        configuration.scalesToFit = true
        if #available(macOS 14.0, *) {
            // Ask WindowServer for the native backing resolution before
            // scaling, instead of letting it choose a reduced capture size.
            configuration.captureResolution = .best
        }
        // Requesting exactly 1/fps lets ScreenCaptureKit quantize the display
        // stream to its internal cadence. At 120 Hz that showed up as a
        // stubborn ~108 fps ceiling even though the source app rendered at
        // 120.0 fps. Asking for 90% of the frame interval (the same workaround
        // OBS uses) keeps a fresh display-buffer notification queued for every
        // vblank at high refresh. A 30 fps request must use the exact interval
        // or it delivers 32-33 fps, which the playout clock then repeats or
        // skips against its 30 fps grid. At 60 Hz and above, the 90% interval
        // is the smoother choice: it keeps a fresh display-buffer notification
        // queued and the source, not the capture cap, decides the final rate.
        configuration.minimumFrameInterval = captureInterval(fps: fps)
        configuration.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        configuration.queueDepth = 3
        configuration.showsCursor = showCursor
        configuration.capturesAudio = true
        configuration.sampleRate = 48_000
        configuration.channelCount = 2
        configuration.excludesCurrentProcessAudio = true

        let filter = SCContentFilter(display: display, excludingWindows: [])
        let stream = SCStream(filter: filter, configuration: configuration, delegate: self)
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: sampleQueue)
        try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: sampleQueue)
        self.stream = stream
        self.configuration = configuration
        try await stream.startCapture()
        log("capture started: \(width)x\(height) @ \(fps) fps")
    }

    public func stop() async {
        guard let stream else { return }
        self.stream = nil
        do {
            try await stream.stopCapture()
        } catch {
            log("capture stop: \(error.localizedDescription)")
        }
        log("capture stopped")
    }

    /// Seeds the cache with the last frame from a previous session.
    ///
    /// A new capturer has no complete frame, and on a still desktop
    /// ScreenCaptureKit can take seconds to deliver the first one. The screen
    /// has not changed, so the previous session's final frame is the current
    /// picture; encoding it makes a reconnect immediate instead of black.
    public func prime(buffer: CVPixelBuffer, ptsMicros: UInt64) {
        forceLock.lock()
        lastCompleteBuffer = buffer
        lastCompletePts = CMTime(value: CMTimeValue(ptsMicros), timescale: 1_000_000)
        forceLock.unlock()
    }

    public func requestFrame() {
        forceLock.lock()
        let cached = lastCompleteBuffer
        let pts = lastCompletePts
        if cached == nil {
            // Nothing captured yet: let the first idle callback through.
            forwardOneIdleFrame = true
        } else {
            forwardOneIdleFrame = false
        }
        forceLock.unlock()
        if let cached {
            // Encode immediately rather than waiting for an idle callback: a
            // still desktop may not deliver one, and a session must not start
            // black. EncodeGate serialises this with the capture queue.
            onFrame?(cached, pts)
        }
    }

    public func setFrameRate(_ fps: Int) async throws {
        guard let stream, let configuration else { return }
        configuration.minimumFrameInterval = captureInterval(fps: fps)
        try await stream.updateConfiguration(configuration)
    }

    /// Follows a display that changed size (plan 05 resize path). Scaling stays
    /// on, so the buffer is exactly the requested size even while
    /// WindowServer finishes re-flowing the desktop.
    public func updateSize(width: Int, height: Int) async throws {
        guard let stream, let configuration else {
            throw HostError.capture("capture is not running")
        }
        configuration.width = width
        configuration.height = height
        try await stream.updateConfiguration(configuration)
    }

    private func captureInterval(fps: Int) -> CMTime {
        let interval = CMTime(value: 1, timescale: CMTimeScale(max(1, fps)))
        return CMTimeMultiplyByFloat64(interval, multiplier: fps <= 30 ? 1.0 : 0.9)
    }

    public func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        if type == .audio {
            if let audio = AudioCapture.samples(sampleBuffer) { onAudio?(audio) }
            return
        }
        guard type == .screen, sampleBuffer.isValid else { return }

        let status = (CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]])
            .flatMap { $0.first }
            .flatMap { $0[.status] as? Int }
            .flatMap { SCFrameStatus(rawValue: $0) }
        guard status == .complete else {
            // Idle/blank frames are normal on a static desktop; they are only
            // reported when they sit inside a visible capture gap.
            nonCompleteFrames += 1
            forceLock.lock()
            let forced = forwardOneIdleFrame
            forwardOneIdleFrame = false
            let cachedBuffer = lastCompleteBuffer
            let cachedPts = lastCompletePts
            forceLock.unlock()
            guard forced else { return }
            // An idle sample often carries no image buffer, so a keyframe
            // request on a static screen would otherwise wait forever and a
            // new session would stay black. Re-encode the last complete frame.
            let sampleBufferImage = CMSampleBufferGetImageBuffer(sampleBuffer)
            guard let pixelBuffer = sampleBufferImage ?? cachedBuffer else { return }
            lastCompleteNs = DispatchTime.now().uptimeNanoseconds
            let pts = sampleBufferImage == nil
                ? cachedPts
                : CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
            // A pending keyframe request needs a frame to encode. This one may
            // be stale, which is fine: the encoder turns it into an IDR and the
            // next real change overwrites it.
            onFrame?(pixelBuffer, pts)
            return
        }

        let now = DispatchTime.now().uptimeNanoseconds
        if lastCompleteNs != 0 {
            let gapMs = (now &- lastCompleteNs) / 1_000_000
            if gapMs >= 250 {
                // WindowServer stopped compositing for us. Without this line a
                // frozen client picture looks like a network or encoder fault.
                log("capture gap \(gapMs) ms (\(nonCompleteFrames) idle/blank frame(s) in between)")
            }
        }
        nonCompleteFrames = 0
        lastCompleteNs = now

        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        forceLock.lock()
        lastCompleteBuffer = pixelBuffer
        lastCompletePts = pts
        forceLock.unlock()
        if !loggedFormat {
            loggedFormat = true
            onFirstComplete?()
            let format = CVPixelBufferGetPixelFormatType(pixelBuffer)
            log("capture buffer: \(CVPixelBufferGetWidth(pixelBuffer))x\(CVPixelBufferGetHeight(pixelBuffer)) format=0x\(String(format: "%08x", format))")
        }
        onFrame?(pixelBuffer, pts)
    }

    public func stream(_ stream: SCStream, didStopWithError error: Error) {
        log("capture stopped with error: \(error.localizedDescription)")
        onError?(error.localizedDescription)
    }
}

public func startCaptureSync(_ capturer: ScreenCapturer, width: Int, height: Int, fps: Int, showCursor: Bool) throws {
    let semaphore = DispatchSemaphore(value: 0)
    let result = ResultBox<Void>()
    Task {
        do {
            try await capturer.start(width: width, height: height, fps: fps, showCursor: showCursor)
            result.set(.success(()))
        } catch {
            result.set(.failure(error))
        }
        semaphore.signal()
    }
    semaphore.wait()
    if let finished = result.get() {
        try finished.get()
    } else {
        throw HostError.capture("capture start did not complete")
    }
}

public func stopCaptureSync(_ capturer: ScreenCapturer) {
    let semaphore = DispatchSemaphore(value: 0)
    Task {
        await capturer.stop()
        semaphore.signal()
    }
    _ = semaphore.wait(timeout: .now() + 3)
}

func updateCaptureFpsSync(_ capturer: ScreenCapturer, fps: Int) throws {
    let semaphore = DispatchSemaphore(value: 0)
    let result = ResultBox<Void>()
    Task {
        do { try await capturer.setFrameRate(fps); result.set(.success(())) }
        catch { result.set(.failure(error)) }
        semaphore.signal()
    }
    guard semaphore.wait(timeout: .now() + 5) == .success, let completed = result.get() else {
        throw HostError.capture("frame rate update timed out")
    }
    try completed.get()
}

public func fitSize(display: SCDisplay, maxWidth: Int, maxHeight: Int) -> (Int, Int) {
    let pixelWidth = max(2, Int(CGDisplayPixelsWide(display.displayID)))
    let pixelHeight = max(2, Int(CGDisplayPixelsHigh(display.displayID)))
    // A zero cap means "native display size". Never upscale: 1440p content
    // must come from a 1440p desktop, not from stretching 1080p pixels.
    let capWidth = maxWidth > 0 ? min(maxWidth, pixelWidth) : pixelWidth
    let capHeight = maxHeight > 0 ? min(maxHeight, pixelHeight) : pixelHeight
    var width = max(2, capWidth)
    var height = Int((Double(width) * Double(pixelHeight) / Double(pixelWidth)).rounded())
    if height > capHeight {
        height = max(2, capHeight)
        width = Int((Double(height) * Double(pixelWidth) / Double(pixelHeight)).rounded())
    }
    width = max(2, width & ~1)
    height = max(2, height & ~1)
    return (width, height)
}

/// One decision per capture. Wait for the winning write to finish before
/// either caller proceeds to publish video or handle a late capture failure.
final class CaptureAdmission: @unchecked Sendable {
    private let lock = NSLock()
    private var pending = true

    @discardableResult
    func open(_ acknowledge: () -> Void) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard pending else { return false }
        pending = false
        acknowledge()
        return true
    }

    func cancel() -> Bool { open {} }
}
