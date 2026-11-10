import Foundation
import QuartzCore

/// Asks the display for the stream's rate and measures what it actually does.
///
/// Presentation stays on arrival (R6): the display link does not draw anything
/// and does not gate a frame. Its job is to tell the system which cadence we
/// want — without it a ProMotion panel sits at 60 Hz — and to report the vsync
/// cadence we actually got, which is the only way to know the request was
/// honoured.
///
/// The link is attached to its own offscreen layer, never to the layer the
/// presenter draws into. A `CAMetalDisplayLink` owns its layer's drawables, and
/// iOS 26 makes `nextDrawable()` on such a layer a hard error: the app died on
/// the first presented frame with `CAMetalLayerInvalidOperation`
/// ("-nextDrawable should not be called when using CAMetalDisplayLink"). The
/// cadence only needs a display to sync to, so a separate layer keeps both
/// jobs: the presenter keeps its drawables, and the link keeps the vsync.
///
/// `CAMetalDisplayLink` is macOS 14 / iOS 17. On an older system there is no
/// way to ask, so the type simply does not exist and the caller keeps the
/// layer's default cadence.
@available(macOS 14.0, iOS 17.0, *)
public final class DisplayLink: NSObject, CAMetalDisplayLinkDelegate {
    /// One tick of the display.
    public struct Tick: Sendable, Equatable {
        /// When the next frame would be shown.
        public let targetPresentation: CFTimeInterval
        /// The gap since the previous tick, in milliseconds. Zero on the first.
        public let gapMilliseconds: Double
    }

    private let link: CAMetalDisplayLink
    /// Kept alive for the link's lifetime; the link does not retain it.
    private let cadenceLayer: CAMetalLayer
    private var lastTarget: CFTimeInterval?
    private var gaps: [Double] = []
    private var running = false

    /// Called on the display link's own thread for every tick.
    public var onTick: (@Sendable (Tick) -> Void)?

    /// How many gaps the percentiles are computed over.
    private static let window = 120

    /// `layer` is the surface the cadence belongs to. The link is attached to a
    /// separate layer so the presenter keeps `nextDrawable()`; see above.
    public init(layer: CAMetalLayer) {
        cadenceLayer = CAMetalLayer()
        cadenceLayer.device = layer.device
        cadenceLayer.framebufferOnly = true
        cadenceLayer.isHidden = true
        link = CAMetalDisplayLink(metalLayer: cadenceLayer)
        super.init()
        link.delegate = self
        link.preferredFrameRateRange = CAFrameRateRange(
            minimum: 60,
            maximum: 120,
            preferred: 120
        )
    }

    /// Asks the display for `fps`, clamped to what it can do.
    ///
    /// Returns whether the display can reach the requested rate; false means
    /// the session is limited by the panel.
    @discardableResult
    public func setFrameRate(_ fps: Int, displayMaximum: Float) -> Bool {
        let range = FrameRateRange(fps: fps, displayMaximum: displayMaximum)
        link.preferredFrameRateRange = CAFrameRateRange(
            minimum: range.minimum,
            maximum: range.maximum,
            preferred: range.preferred
        )
        return range.isReachable(fps: fps)
    }

    public func start() {
        guard !running else { return }
        running = true
        link.add(to: .main, forMode: .common)
    }

    public func stop() {
        guard running else { return }
        running = false
        link.remove(from: .main, forMode: .common)
        lastTarget = nil
    }

    /// The median gap between ticks, in milliseconds.
    ///
    /// At 120 Hz this is about 8.3 ms; at 60 Hz about 16.7. A value near 16.7
    /// after asking for 120 means the panel did not honour the request.
    public var gapP50Milliseconds: Double {
        Self.percentile(gaps, 0.50)
    }

    /// The 95th percentile gap. The milestone's bar is ≤ 12.5 ms at 120 fps.
    public var gapP99Milliseconds: Double {
        Self.percentile(gaps, 0.99)
    }

    /// The rate the display is actually running at, from the median gap.
    public var measuredRefreshRate: Double {
        let median = gapP50Milliseconds
        return median > 0 ? 1000 / median : 0
    }

    public func metalDisplayLink(
        _ link: CAMetalDisplayLink,
        needsUpdate update: CAMetalDisplayLink.Update
    ) {
        // Nothing is drawn here: the picture is presented on arrival. The tick
        // exists for the cadence and the measurement.
        let target = update.targetPresentationTimestamp
        let gap: Double
        if let lastTarget, target > lastTarget {
            gap = (target - lastTarget) * 1000
        } else {
            gap = 0
        }
        lastTarget = target
        if gap > 0 {
            if gaps.count >= Self.window {
                gaps.removeFirst(gaps.count - Self.window)
            }
            gaps.append(gap)
        }
        onTick?(Tick(targetPresentation: target, gapMilliseconds: gap))
    }

    /// Nearest-rank, so a percentile is a gap that actually happened.
    private static func percentile(_ samples: [Double], _ fraction: Double) -> Double {
        guard !samples.isEmpty else { return 0 }
        let sorted = samples.sorted()
        let position = Int((Double(sorted.count - 1) * fraction).rounded())
        return sorted[min(max(position, 0), sorted.count - 1)]
    }
}
