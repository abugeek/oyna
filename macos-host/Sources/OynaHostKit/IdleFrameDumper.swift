import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Writes the captured source frame each time capture goes still.
///
/// 07-M0 measures sharpness by scoring presented viewer frames against the
/// frame the host was showing when motion stopped, so that frame has to exist
/// somewhere. ScreenCaptureKit stops delivering frames on a still screen, which
/// makes "the frame before the gap" exactly the picture the viewer settles on.
///
/// This is a measurement-only path (`--dump-frame-on-idle`), so it keeps one
/// frame and writes it rarely rather than holding a ring of buffers.
public final class IdleFrameDumper {
    /// A gap longer than this means motion stopped. One 60 Hz frame interval is
    /// 16.7 ms, so 250 ms cannot be produced by normal cadence jitter.
    public static let defaultGapSeconds: TimeInterval = 0.25

    private let directory: URL
    private let gap: TimeInterval
    private let context = CIContext(options: [.useSoftwareRenderer: false])
    private let lock = NSLock()

    private var lastBuffer: CVPixelBuffer?
    private var lastPtsSeconds: Double = 0
    private var lastArrival: TimeInterval = 0
    private var written = 0

    public init(directory: URL, gapSeconds: TimeInterval = IdleFrameDumper.defaultGapSeconds) {
        self.directory = directory
        self.gap = gapSeconds
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    /// Calls from the capture queue only; the lock is for the PNG write, which
    /// happens on the same queue but must not interleave with a shutdown.
    public func note(_ buffer: CVPixelBuffer, pts: CMTime, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        lock.lock()
        let still = lastBuffer
        let stillPts = lastPtsSeconds
        let gapSincePrevious = now - lastArrival
        lastBuffer = buffer
        lastPtsSeconds = CMTimeGetSeconds(pts)
        lastArrival = now
        lock.unlock()

        // The first frame has no predecessor, and a gap only means "the screen
        // stopped" if there was a frame before it.
        guard let still, gapSincePrevious > gap else { return }
        write(still, pts: stillPts)
    }

    /// Writes one frame. Exposed for tests and for the shutdown flush.
    public func write(_ buffer: CVPixelBuffer, pts: Double) {
        let image = CIImage(cvPixelBuffer: buffer)
        guard let cgImage = context.createCGImage(image, from: image.extent) else { return }
        let name = Self.filename(ptsSeconds: pts)
        let url = directory.appendingPathComponent(name)
        guard let destination = CGImageDestinationCreateWithURL(url as CFURL,
                                                               UTType.png.identifier as CFString,
                                                               1, nil) else { return }
        CGImageDestinationAddImage(destination, cgImage, nil)
        guard CGImageDestinationFinalize(destination) else { return }
        lock.lock()
        written += 1
        lock.unlock()
        log("idle frame: wrote \(name)")
    }

    /// `frame-<seconds>s.png`, matching the PTS names `scripts/text-sharpness`
    /// already reads, so no second naming convention has to exist.
    public static func filename(ptsSeconds: Double) -> String {
        String(format: "frame-%.3fs.png", ptsSeconds)
    }

    public var framesWritten: Int {
        lock.lock()
        defer { lock.unlock() }
        return written
    }
}
