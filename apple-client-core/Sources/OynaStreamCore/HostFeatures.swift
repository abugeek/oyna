import Foundation

public struct HostFeatures: Codable, Equatable, Sendable {
    public var version: Int
    public var audio: Bool
    public var clipboard: Bool
    public var displays: [RemoteDisplay]
    public var frameRateControl: Bool?
    /// The host emits an idle OYN2 ping so clients can tell a static screen
    /// from a dead UDP path.
    public var heartbeat: Bool?
    /// Audio encodings the host can send (`"pcm"`, `"opus"`). Absent means PCM
    /// only; see ``AudioNegotiation``.
    public var audioCodecs: [String]?
    /// The host offers game mode (Phase 3 plan 02). Absent means it does not,
    /// and the viewer hides the Desk/Game switch rather than sending a command
    /// nothing would answer.
    public var game: GameCapability?
    /// This viewer may watch but not control. Absent means it may control, or
    /// the host is too old to say.
    public var viewOnly: Bool?

    public var canUseClipboard: Bool { clipboard && viewOnly != true }

    public init(version: Int = 1, audio: Bool = false, clipboard: Bool = false, displays: [RemoteDisplay] = [], frameRateControl: Bool? = nil, heartbeat: Bool? = nil, audioCodecs: [String]? = nil, game: GameCapability? = nil) {
        self.version = version
        self.audio = audio
        self.clipboard = clipboard
        self.displays = displays
        self.frameRateControl = frameRateControl
        self.heartbeat = heartbeat
        self.audioCodecs = audioCodecs
        self.game = game
    }
}

/// The host's `game` capabilities object (Phase 3 plan 02).
public struct GameCapability: Codable, Equatable, Sendable {
    /// Protocol version. This build understands 1.
    public var version: Int

    public init(version: Int = 1) {
        self.version = version
    }
}
