import Foundation

/// What the host reports back to whatever is wrapping it: the menu-bar app
/// draws a banner and a viewer count from these, the CLI ignores them.
///
/// Part A keeps this deliberately tiny. Plan 09's Rust engine has the same two
/// events in its own vocabulary, so `RustEngine` can satisfy it unchanged.
public protocol HostEvents: AnyObject {
    /// A viewer finished pairing and its stream is about to start.
    func sessionStarted(peer: String, canControl: Bool)
    /// The viewer's connection ended for any reason.
    func sessionEnded(peer: String)
}

/// A switch every live session consults before sending a frame.
///
/// Pause has to reach sessions that are already streaming, so it lives outside
/// `HostOptions` (a value type captured when the server starts). Sessions read
/// it per frame; flipping it costs one atomic load, not a restart.
public final class PauseGate {
    private let lock = NSLock()
    private var paused = false

    public init() {}

    public var isPaused: Bool {
        lock.lock()
        defer { lock.unlock() }
        return paused
    }

    /// Returns the new value only when it changed, so a session can decide
    /// whether to tell its viewer about the transition.
    @discardableResult
    public func set(_ value: Bool) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard paused != value else { return false }
        paused = value
        return true
    }
}
