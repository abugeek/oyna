import Foundation

/// OPV1 framing errors.
///
/// `code` is the stable lower-case string shared with
/// `tests/conformance/opv1-vectors.json` and the Rust/Kotlin ports; see
/// `docs/design/opv1-wire.md` section 5. The associated values are for logs
/// and debugging only and never appear on the wire.
public enum OPV1Error: Error, Equatable, Sendable, LocalizedError {
    /// The first four bytes are not `OPV1`.
    case badMagic
    /// Fewer bytes than the 16-byte header, or fewer than the declared payload.
    case truncated(needed: Int, actual: Int)
    /// Only the strict ``PacketType/init(strict:)`` parser returns this.
    case unknownType(UInt8)
    /// The declared payload is above 16 MiB; rejected before allocating.
    case lengthExceedsMax(Int)
    /// The exact decoder saw bytes after the frame, or an encoder header and
    /// payload disagreed.
    case payloadLengthMismatch(expected: Int, actual: Int)
    /// A caller-provided encode buffer cannot hold the frame.
    case bufferTooSmall(needed: Int, available: Int)

    /// Stable lower-case code used by the conformance corpus.
    public var code: String {
        switch self {
        case .badMagic: "bad_magic"
        case .truncated: "truncated"
        case .unknownType: "unknown_type"
        case .lengthExceedsMax: "length_exceeds_max"
        case .payloadLengthMismatch: "payload_length_mismatch"
        case .bufferTooSmall: "buffer_too_small"
        }
    }

    public var errorDescription: String? {
        switch self {
        case .badMagic:
            "Invalid OPV1 stream: the frame does not start with OPV1."
        case .truncated(let needed, let actual):
            "Truncated OPV1 frame: needed \(needed) bytes, got \(actual)."
        case .unknownType(let value):
            "Unknown OPV1 packet type \(value)."
        case .lengthExceedsMax(let length):
            "OPV1 payload length \(length) exceeds the \(OPV1Header.maximumPayload)-byte maximum."
        case .payloadLengthMismatch(let expected, let actual):
            "OPV1 payload length mismatch: expected \(expected), got \(actual)."
        case .bufferTooSmall(let needed, let available):
            "OPV1 encode buffer too small: needed \(needed) bytes, got \(available)."
        }
    }
}
