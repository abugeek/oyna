import Foundation
import QuartzCore

/// Asks the display for the stream's rate, where the system supports it.
///
/// `CAMetalDisplayLink` is macOS 14 / iOS 17. The Mac app still deploys to
/// macOS 13, so the availability check lives here rather than in two apps: on
/// an older system this type exists, does nothing, and reports that it could
/// not measure.
public final class DisplayCadence {
    /// What the display is doing, for the stats overlay and the records.
    public struct Report: Sendable, Equatable {
        /// The rate the stream asked for.
        public var requestedFps: Int = 0
        /// False when the panel cannot reach `requestedFps`.
        public var reachable: Bool = true
        /// The rate the display is actually running at, from the median gap.
        public var measuredRefreshRate: Double = 0
        public var gapP50Milliseconds: Double = 0
        public var gapP99Milliseconds: Double = 0
        /// False on a system too old to ask.
        public var supported: Bool = false
    }

    private let link: AnyObject?
    private var requestedFps = 0
    private var reachable = true

    public init(layer: CAMetalLayer) {
        if #available(macOS 14.0, iOS 17.0, *) {
            link = DisplayLink(layer: layer)
        } else {
            link = nil
        }
    }

    /// Asks the display for `fps`, clamped to what it can do.
    ///
    /// Returns whether the panel can reach the requested rate; false means the
    /// session is limited by the display and the shell should say so.
    @discardableResult
    public func setFrameRate(_ fps: Int, displayMaximum: Float) -> Bool {
        requestedFps = fps
        guard #available(macOS 14.0, iOS 17.0, *), let link = link as? DisplayLink else {
            reachable = true
            return true
        }
        reachable = link.setFrameRate(fps, displayMaximum: displayMaximum)
        return reachable
    }

    public func start() {
        guard #available(macOS 14.0, iOS 17.0, *), let link = link as? DisplayLink else { return }
        link.start()
    }

    public func stop() {
        guard #available(macOS 14.0, iOS 17.0, *), let link = link as? DisplayLink else { return }
        link.stop()
    }

    public var report: Report {
        guard #available(macOS 14.0, iOS 17.0, *), let link = link as? DisplayLink else {
            return Report(requestedFps: requestedFps, reachable: reachable, supported: false)
        }
        return Report(
            requestedFps: requestedFps,
            reachable: reachable,
            measuredRefreshRate: link.measuredRefreshRate,
            gapP50Milliseconds: link.gapP50Milliseconds,
            gapP99Milliseconds: link.gapP99Milliseconds,
            supported: true
        )
    }
}
