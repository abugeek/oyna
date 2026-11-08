import Foundation

/// The frame-rate range to ask the display for.
///
/// ProMotion and adaptive-sync panels only run above 60 Hz when something asks
/// them to. The request is a `CAFrameRateRange`, and the rule for building one
/// is small enough to test without a display — which matters, because the
/// device that can prove it is not the machine that builds it.
///
/// A fixed range (`minimum == maximum == preferred`) is deliberate: the stream
/// has one rate and the panel should match it, not adapt to whatever the
/// compositor feels like. Adaptive ranges are for animation, not for video that
/// arrives on its own schedule.
public struct FrameRateRange: Sendable, Equatable {
    public let minimum: Float
    public let maximum: Float
    public let preferred: Float

    /// The range for a stream at `fps` on a display that can do
    /// `displayMaximum` hertz.
    ///
    /// A rate the display cannot reach is clamped rather than refused: asking a
    /// 60 Hz panel for 120 gets 60, which is the honest answer and keeps the
    /// picture moving. A non-positive rate falls back to 60, the rate every
    /// display has.
    public init(fps: Int, displayMaximum: Float) {
        let ceiling = displayMaximum > 0 ? displayMaximum : 60
        let wanted = fps > 0 ? Float(fps) : 60
        let rate = min(max(wanted, 1), ceiling)
        minimum = rate
        maximum = rate
        preferred = rate
    }

    /// Whether the display can actually reach the requested rate.
    ///
    /// False means the session is limited by the panel, which the shell should
    /// say out loud rather than silently showing 60 fps.
    public func isReachable(fps: Int) -> Bool {
        fps <= 0 || Float(fps) <= maximum
    }
}
