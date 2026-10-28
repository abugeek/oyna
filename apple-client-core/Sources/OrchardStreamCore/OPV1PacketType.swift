import Foundation

/// OPV1 packet type (`docs/design/opv1-wire.md` section 2.2).
///
/// ``unknown(_:)`` carries any unassigned wire byte. Framing accepts it and
/// the application ignores it, so a future extension can never close a
/// connection (D-03). Only ``init(strict:)`` rejects an unknown type.
public enum PacketType: Equatable, Sendable {
    case hello
    case helloAck
    case video
    case mouse
    case key
    case control
    case ping
    case pong
    case nack
    case feedback
    case timing
    case capabilities
    case audio
    case clipboard
    case notice
    case gamepad
    /// An unassigned type. Framing forwards it unchanged.
    case unknown(UInt8)

    /// Map a wire byte without rejecting unknown values.
    public init(wire: UInt8) {
        switch wire {
        case 1: self = .hello
        case 2: self = .helloAck
        case 3: self = .video
        case 4: self = .mouse
        case 5: self = .key
        case 6: self = .control
        case 7: self = .ping
        case 8: self = .pong
        case 9: self = .nack
        case 10: self = .feedback
        case 11: self = .timing
        case 12: self = .capabilities
        case 13: self = .audio
        case 14: self = .clipboard
        case 15: self = .notice
        case 16: self = .gamepad
        default: self = .unknown(wire)
        }
    }

    /// The strict parser for callers that need an exhaustive enum.
    ///
    /// - Throws: ``OPV1Error/unknownType(_:)`` for an unassigned type.
    public init(strict wire: UInt8) throws {
        let type = PacketType(wire: wire)
        if case .unknown(let value) = type {
            throw OPV1Error.unknownType(value)
        }
        self = type
    }

    /// The wire byte for this type.
    public var wireID: UInt8 {
        switch self {
        case .hello: 1
        case .helloAck: 2
        case .video: 3
        case .mouse: 4
        case .key: 5
        case .control: 6
        case .ping: 7
        case .pong: 8
        case .nack: 9
        case .feedback: 10
        case .timing: 11
        case .capabilities: 12
        case .audio: 13
        case .clipboard: 14
        case .notice: 15
        case .gamepad: 16
        case .unknown(let value): value
        }
    }

    /// Lower-case name used by logs and the conformance vectors.
    public var name: String {
        switch self {
        case .hello: "hello"
        case .helloAck: "helloAck"
        case .video: "video"
        case .mouse: "mouse"
        case .key: "key"
        case .control: "control"
        case .ping: "ping"
        case .pong: "pong"
        case .nack: "nack"
        case .feedback: "feedback"
        case .timing: "timing"
        case .capabilities: "capabilities"
        case .audio: "audio"
        case .clipboard: "clipboard"
        case .notice: "notice"
        case .gamepad: "gamepad"
        case .unknown: "unknown"
        }
    }
}

/// Video payload flag bit 0 (header flags and payload byte 8 mirror it).
public enum VideoFlags: UInt8, Sendable {
    case keyframe = 1
}

/// Mouse actions (`docs/design/opv1-wire.md` section 3.4).
public enum MouseAction: UInt8, Sendable {
    case move = 0
    case down = 1
    case up = 2
    case scroll = 3
    case relative = 4
}

/// Mouse button bits carried in the complete held-state mask.
public enum MouseButton: UInt8, Sendable {
    case left = 1
    case right = 2
    case middle = 4
}

/// Control commands (`docs/design/opv1-wire.md` section 3.6).
public enum ControlCommand: UInt8, Sendable {
    case requestKeyframe = 1
    case setBitrate = 2
    case setFps = 3
    case capabilities = 20
    case audio = 21
    case selectDisplay = 22
    case clipboardRead = 23
}

/// `helloAck` status byte.
public enum AckStatus: UInt8, Sendable {
    case ok = 0
    case busy = 1
    case unsupported = 2
    case badRequest = 3
}
