import Foundation

public struct HostFeatures: Codable, Equatable, Sendable {
    public var version: Int
    public var audio: Bool
    public var clipboard: Bool
    public var displays: [RemoteDisplay]
    public var frameRateControl: Bool?

    public init(version: Int = 1, audio: Bool = false, clipboard: Bool = false, displays: [RemoteDisplay] = [], frameRateControl: Bool? = nil) {
        self.version = version
        self.audio = audio
        self.clipboard = clipboard
        self.displays = displays
        self.frameRateControl = frameRateControl
    }
}
