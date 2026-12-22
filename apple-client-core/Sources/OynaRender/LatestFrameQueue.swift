import Foundation

/// Hands frames to a slow consumer without ever making the producer wait.
///
/// `CAMetalLayer.nextDrawable()` blocks until the compositor gives a drawable
/// back. Called where frames arrive, that wait reaches the decoder and then the
/// socket, and the picture falls behind the host for as long as things move.
/// Here `draw` runs on its own queue and only the newest waiting frame is kept,
/// so a busy display costs frames, never delay. The last frame is always drawn.
public final class LatestFrameQueue<Frame: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var pending: Frame?
    private var draining = false
    private let queue = DispatchQueue(label: "dev.oyna.render.latest", qos: .userInteractive)
    private let draw: @Sendable (Frame) -> Void

    public init(draw: @escaping @Sendable (Frame) -> Void) { self.draw = draw }

    /// Replaces the waiting frame. Returns at once.
    public func submit(_ frame: Frame) {
        let start = lock.withLock {
            pending = frame
            defer { draining = true }
            return !draining
        }
        if start { queue.async { self.drain() } }
    }

    /// Forgets the waiting frame, for the end of a session.
    public func clear() { lock.withLock { pending = nil } }

    private func drain() {
        while let frame = next() { autoreleasepool { draw(frame) } }
    }

    private func next() -> Frame? {
        lock.withLock {
            defer { pending = nil }
            if pending == nil { draining = false }
            return pending
        }
    }
}
