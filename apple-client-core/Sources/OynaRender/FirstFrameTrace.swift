import Foundation
import QuartzCore

/// One user request, including any codec fallback before a picture arrives.
/// All stages use the viewer's media clock, never the host's PTS.
public final class FirstFrameTrace: @unchecked Sendable {
    public enum Stage: String, CaseIterable { case open, stream, video, decoded }
    public enum Endpoint: String { case metal, layer, simulator }
    private let lock = NSLock()
    private let start: CFTimeInterval
    private let platform: String
    private let origin: String
    private var times: [Stage: CFTimeInterval] = [:]
    private var finished = false

    public init(start: CFTimeInterval = CACurrentMediaTime(), fromCard: Bool = true) {
        self.start = start
        self.origin = fromCard ? "card" : "connect"
        #if os(macOS)
        platform = "macos"
        #else
        platform = "ios"
        #endif
    }

    public var pending: Bool { lock.withLock { !finished } }

    public func mark(_ stage: Stage, at time: CFTimeInterval = CACurrentMediaTime()) {
        lock.withLock {
            if !finished, times[stage] == nil, time >= start { times[stage] = time }
        }
    }

    /// A discarded drawable can report zero. Keep observing until one is shown.
    public func finish(_ endpoint: Endpoint, at time: CFTimeInterval) -> String? {
        lock.withLock {
            guard !finished, let decoded = times[.decoded], time >= decoded, time.isFinite else { return nil }
            finished = true
            func us(_ at: CFTimeInterval) -> Int { Int(((at - start) * 1_000_000).rounded()) }
            var line = "oyna_startup platform=\(platform) origin=\(origin) endpoint=\(endpoint.rawValue)"
            for stage in Stage.allCases {
                if let at = times[stage] { line += " \(stage.rawValue)_us=\(us(at))" }
            }
            return line + " first_us=\(us(time))"
        }
    }
}
