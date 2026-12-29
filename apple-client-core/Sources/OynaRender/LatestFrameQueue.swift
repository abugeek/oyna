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
    public typealias Retry = @Sendable () -> Void
    private struct Item: Sendable {
        let frame: Frame
        let generation: UInt64
        let retries: Int
    }
    private var generation: UInt64 = 0
    private var pending: Item?
    private var draining = false
    private let queue = DispatchQueue(label: "dev.oyna.render.latest", qos: .userInteractive)
    private let draw: @Sendable (Frame, Retry?) -> Void

    public init(draw: @escaping @Sendable (Frame) -> Void) {
        self.draw = { frame, _ in draw(frame) }
    }

    public init(drawWithRetry: @escaping @Sendable (Frame, Retry?) -> Void) {
        self.draw = drawWithRetry
    }

    /// Replaces the waiting frame. Returns at once.
    public func submit(_ frame: Frame, retries: Int = 0) {
        let start = lock.withLock {
            generation &+= 1
            pending = Item(frame: frame, generation: generation, retries: retries)
            defer { draining = true }
            return !draining
        }
        if start { queue.async { self.drain() } }
    }

    /// Forgets the waiting frame, for the end of a session.
    public func clear() {
        lock.withLock {
            generation &+= 1
            pending = nil
        }
    }

    private func drain() {
        while let item = next() { autoreleasepool { display(item) } }
    }

    // A missing drawable may be the only picture of a still desktop. Retry
    // off the decode path, only while this exact submission remains newest.
    private func display(_ item: Item) {
        guard item.retries > 0 else { return draw(item.frame, nil) }
        draw(item.frame) { [weak self] in
            self?.queue.asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self] in
                guard let self, self.lock.withLock({ self.generation == item.generation }) else { return }
                self.display(Item(frame: item.frame, generation: item.generation, retries: item.retries - 1))
            }
        }
    }

    private func next() -> Item? {
        lock.withLock {
            defer { pending = nil }
            if pending == nil { draining = false }
            return pending
        }
    }
}
