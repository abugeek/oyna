import Foundation

/// Remembers the last pause state a viewer was told about.
///
/// A paused session drops frames, and the frame callback runs at up to 144 Hz,
/// so "notify the viewer" has to be edge-triggered: the notice goes out once per
/// transition, not once per dropped frame. This is separated from the session so
/// the rule can be tested without a capture device.
public struct PauseNotice {
    private var announced: Bool?

    public init() {}

    /// Returns true when this state differs from the last one announced, and
    /// records it. Call it on every frame; it is cheap and idempotent.
    public mutating func shouldAnnounce(_ paused: Bool) -> Bool {
        guard announced != paused else { return false }
        announced = paused
        return true
    }

    /// The last state a viewer was told about, for the session's log line.
    public var lastAnnounced: Bool? { announced }
}
