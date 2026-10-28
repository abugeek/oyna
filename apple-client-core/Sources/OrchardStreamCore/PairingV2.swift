import COrchardPairing
import CryptoKit
import Foundation

/// Wire constants and framing for pairing v2 (OPA2).
///
/// The values mirror `crates/pairing/include/pairing_v2.h` and section 2.4 of
/// `docs/design/pairing-v2.md`; `PairingV2LimitsTests` asserts they still agree
/// with the C header.
public enum PairingV2Limits {
    public static let version: UInt8 = 1
    public static let maxClientIdLength = 64
    public static let pakeStep1Length = 48
    public static let pakeStep2Length = 32
    /// "OPA2" + version + length + client id + step-1 point.
    public static let clientHelloMax = 6 + maxClientIdLength + pakeStep1Length
    /// "OPA2" + version + step-2 point.
    public static let serverReplyLength = 5 + pakeStep2Length
    /// "OPC2" / "OPS2" + MAC.
    public static let confirmLength = 4 + 32
    /// "OPAE" + reason + detail.
    public static let abortLength = 4 + 2
    public static let tokenLength = 32
    public static let magic = Data("OPA2".utf8)
    public static let abortMagic = Data("OPAE".utf8)
    public static let clientConfirmMagic = Data("OPC2".utf8)
    public static let serverConfirmMagic = Data("OPS2".utf8)
    public static let legacyMagic = Data("OPA1".utf8)
}

/// Why a host aborted a pairing run. The host never sends a secret in a frame.
public enum PairingV2AbortReason: UInt8, Sendable, Equatable {
    case confirmMismatch = 1
    case pinExpired = 2
    case tooManyAttempts = 3
    case legacyRejected = 4
    case unsupportedVersion = 5
    case malformed = 6
    case unexpectedProtocol = 7
}

/// A frame that cannot be parsed. Lengths come off the wire, so every check is
/// explicit: Swift traps on a bad integer conversion or a bad slice index.
public enum PairingV2FrameError: Error, Equatable, Sendable, CustomStringConvertible {
    case truncated(expected: Int, actual: Int)
    case badMagic(found: String)
    case unsupportedVersion(UInt8)
    case invalidClientIdLength(UInt8)
    case abort(PairingV2AbortReason, detail: UInt8)
    case trailingBytes(expected: Int, actual: Int)

    public var description: String {
        switch self {
        case .truncated(let expected, let actual):
            return "pairing frame truncated (\(actual) of \(expected) bytes)"
        case .badMagic(let found):
            return "unexpected pairing magic \(found)"
        case .unsupportedVersion(let version):
            return "unsupported pairing version \(version)"
        case .invalidClientIdLength(let length):
            return "invalid pairing client id length \(length)"
        case .abort(let reason, let detail):
            return "pairing aborted (\(reason), detail \(detail))"
        case .trailingBytes(let expected, let actual):
            return "pairing frame carried \(actual) bytes, expected \(expected)"
        }
    }
}

/// Splits an OPA2 client hello into its parts. Pure parsing, no PAKE.
public struct PairingV2ClientHello: Equatable, Sendable {
    public let version: UInt8
    public let clientId: String
    public let pakeMessage: Data

    /// Parses a hello, rejecting anything that is not exactly one frame.
    public init(frame: Data) throws {
        let bytes = [UInt8](frame)
        guard bytes.count >= 6 else {
            throw PairingV2FrameError.truncated(expected: 6, actual: bytes.count)
        }
        guard Data(bytes[0..<4]) == PairingV2Limits.magic else {
            throw PairingV2FrameError.badMagic(found: PairingV2Frames.printableMagic(bytes[0..<4]))
        }
        guard bytes.count <= PairingV2Limits.clientHelloMax else {
            throw PairingV2FrameError.truncated(
                expected: PairingV2Limits.clientHelloMax, actual: bytes.count)
        }
        version = bytes[4]
        guard version == PairingV2Limits.version else {
            throw PairingV2FrameError.unsupportedVersion(version)
        }
        let idLength = Int(bytes[5])
        guard idLength >= 1, idLength <= PairingV2Limits.maxClientIdLength else {
            throw PairingV2FrameError.invalidClientIdLength(bytes[5])
        }
        let expected = 6 + idLength + PairingV2Limits.pakeStep1Length
        guard bytes.count == expected else {
            throw PairingV2FrameError.truncated(expected: expected, actual: bytes.count)
        }
        let idBytes = Data(bytes[6..<(6 + idLength)])
        // `String(decoding:)` never fails; validate the bytes are printable ASCII
        // first so a client id cannot smuggle control characters into a log or a
        // keychain account.
        guard idBytes.allSatisfy({ $0 >= 0x21 && $0 <= 0x7e }), let id = String(data: idBytes, encoding: .utf8) else {
            throw PairingV2FrameError.invalidClientIdLength(bytes[5])
        }
        clientId = id
        pakeMessage = Data(bytes[(6 + idLength)...])
    }
}

public enum PairingV2Frames {
    /// Renders a magic for an error message without echoing binary junk.
    static func printableMagic(_ bytes: ArraySlice<UInt8>) -> String {
        let text = bytes.map { byte -> String in
            (0x20...0x7e).contains(byte) ? String(UnicodeScalar(byte)) : "?"
        }
        return text.joined()
    }

    /// Parses an abort frame into the reason the host sent.
    public static func abortReason(_ frame: Data) -> PairingV2AbortReason? {
        let bytes = [UInt8](frame)
        guard bytes.count == PairingV2Limits.abortLength, Data(bytes[0..<4]) == PairingV2Limits.abortMagic else {
            return nil
        }
        return PairingV2AbortReason(rawValue: bytes[4])
    }

    /// True when the frame starts with the legacy `OPA1` magic.
    public static func isLegacy(_ frame: Data) -> Bool {
        frame.count >= 4 && frame.prefix(4) == PairingV2Limits.legacyMagic
    }
}

/// Bytes that must not linger: wipe a scratch buffer before it goes out of scope.
///
/// `memset_s` cannot be optimised away, unlike a plain loop assignment.
enum SecureBytes {
    static func wipe(_ bytes: inout [UInt8]) {
        guard !bytes.isEmpty else { return }
        bytes.withUnsafeMutableBytes { raw in
            if let base = raw.baseAddress {
                memset_s(base, raw.count, 0, raw.count)
            }
        }
    }

    static func wipe(_ data: inout Data) {
        guard !data.isEmpty else { return }
        data.withUnsafeMutableBytes { raw in
            if let base = raw.baseAddress {
                memset_s(base, raw.count, 0, raw.count)
            }
        }
    }
}

/// The 32-byte long-term token a pairing produces.
///
/// Backed by `SymmetricKey`, which zeroizes on release. `description` is redacted
/// so a token cannot reach a log through string interpolation.
public struct PairingToken: CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    private let key: SymmetricKey

    public init(bytes: Data) throws {
        guard bytes.count == PairingV2Limits.tokenLength else {
            throw PairingV2Error.bufferTooSmall
        }
        key = SymmetricKey(data: bytes)
    }

    /// A copy for a caller that must hand the token to Keychain or a frame.
    /// Wipe it when done; this type cannot control the copy.
    public func copyBytes() -> Data {
        key.withUnsafeBytes { Data($0) }
    }

    public func withUnsafeBytes<Result>(_ body: (UnsafeRawBufferPointer) throws -> Result) rethrows -> Result {
        try key.withUnsafeBytes(body)
    }

    public var description: String { "<pairing token redacted>" }
    public var debugDescription: String { description }
}

/// Status codes from `pairing_v2.h`, mapped to a Swift error.
public enum PairingV2Error: Error, Equatable, CustomStringConvertible {
    case invalidArgument
    case wrongState
    case confirmMismatch
    case malformedFrame
    case incompatible
    case internalFailure
    case pinPolicy
    case bufferTooSmall
    case contextUnavailable
    case status(Int32)

    init(status: Int32) {
        switch status {
        case PAIR_V2_INVALID: self = .invalidArgument
        case PAIR_V2_STATE: self = .wrongState
        case PAIR_V2_CONFIRM_MISMATCH: self = .confirmMismatch
        case PAIR_V2_MALFORMED: self = .malformedFrame
        case PAIR_V2_INCOMPATIBLE: self = .incompatible
        case PAIR_V2_INTERNAL: self = .internalFailure
        case PAIR_V2_PIN_POLICY: self = .pinPolicy
        default: self = .status(status)
        }
    }

    public var description: String {
        switch self {
        case .invalidArgument: return "pairing rejected an invalid argument"
        case .wrongState: return "pairing was called in the wrong order"
        case .confirmMismatch: return "pairing confirmation mismatch"
        case .malformedFrame: return "malformed pairing message"
        case .incompatible: return "pairing protocol incompatible"
        case .internalFailure: return "pairing core failed"
        case .pinPolicy: return "pairing PIN expired or already used"
        case .bufferTooSmall: return "pairing buffer too small"
        case .contextUnavailable: return "pairing context could not be created"
        case .status(let status): return "pairing core status \(status)"
        }
    }
}

/// Client half of the OPA2 state machine, driven through the Rust C ABI.
///
/// The context is single-use and confined to one thread at a time, like the C
/// handle it wraps; `deinit` frees it. Nothing here re-implements CPace.
public final class PairingV2Client {
    private var context: OpaquePointer?

    /// - Parameters:
    ///   - pin: the 6-digit PIN. Never logged.
    ///   - clientId: 1...64 printable ASCII bytes, stable per installation.
    ///   - binding: SHA-256 of the server leaf certificate seen on this
    ///     connection (`Hs'`).
    public init(pin: String, clientId: String, binding: Data) throws {
        guard pairingPinIsValid(pin), pairingClientIdIsValid(clientId), binding.count == 32 else {
            throw PairingV2Error.invalidArgument
        }
        let created: OpaquePointer? = pin.withCString { pinPointer in
            clientId.withCString { idPointer in
                binding.withUnsafeBytes { raw in
                    guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                        return nil
                    }
                    return pair_v2_client_new(pinPointer, idPointer, base)
                }
            }
        }
        guard let created else { throw PairingV2Error.contextUnavailable }
        context = created
    }

    deinit {
        if let context {
            pair_v2_ctx_free(context)
        }
    }

    /// The `OPA2` client hello, at most `clientHelloMax` bytes.
    public func helloFrame() throws -> Data {
        var output = [UInt8](repeating: 0, count: PairingV2Limits.clientHelloMax)
        defer { SecureBytes.wipe(&output) }
        var length = 0
        try check(pair_v2_client_hello(context, &output, output.count, &length))
        guard length > 0, length <= output.count else { throw PairingV2Error.wrongState }
        return Data(output[0..<length])
    }

    /// Consumes the server reply and returns `OPC2` plus the new long-term token.
    public func finish(serverReply: Data) throws -> (confirm: Data, token: PairingToken) {
        guard serverReply.count == PairingV2Limits.serverReplyLength else {
            if let reason = PairingV2Frames.abortReason(serverReply) {
                throw PairingV2FrameError.abort(reason, detail: 0)
            }
            throw PairingV2FrameError.truncated(
                expected: PairingV2Limits.serverReplyLength, actual: serverReply.count)
        }
        var confirm = [UInt8](repeating: 0, count: PairingV2Limits.confirmLength)
        var tokenBytes = [UInt8](repeating: 0, count: PairingV2Limits.tokenLength)
        defer {
            SecureBytes.wipe(&confirm)
            SecureBytes.wipe(&tokenBytes)
        }
        var length = 0
        let status = serverReply.withUnsafeBytes { reply -> Int32 in
            guard let replyBase = reply.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                return PAIR_V2_INVALID
            }
            return tokenBytes.withUnsafeMutableBufferPointer { token in
                pair_v2_client_finish(
                    context, replyBase, reply.count, &confirm, confirm.count,
                    &length, token.baseAddress)
            }
        }
        try check(status)
        guard length == PairingV2Limits.confirmLength else { throw PairingV2Error.wrongState }
        return (Data(confirm), try PairingToken(bytes: Data(tokenBytes)))
    }

    /// Verifies the host's `OPS2` confirmation.
    public func verify(serverConfirm: Data) throws {
        guard serverConfirm.count == PairingV2Limits.confirmLength else {
            if let reason = PairingV2Frames.abortReason(serverConfirm) {
                throw PairingV2FrameError.abort(reason, detail: 0)
            }
            throw PairingV2FrameError.truncated(
                expected: PairingV2Limits.confirmLength, actual: serverConfirm.count)
        }
        let status: Int32 = serverConfirm.withUnsafeBytes { frame -> Int32 in
            guard let base = frame.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                return PAIR_V2_INVALID
            }
            return pair_v2_client_verify(context, base, frame.count)
        }
        try check(status)
    }

    private func check(_ status: Int32) throws {
        guard status != PAIR_V2_OK else { return }
        throw PairingV2Error(status: status)
    }
}

/// The host's result of verifying `OPC2`.
public struct PairingV2Verified: Sendable {
    public let confirm: Data
    public let token: PairingToken
    public let clientId: String

    public init(confirm: Data, token: PairingToken, clientId: String) {
        self.confirm = confirm
        self.token = token
        self.clientId = clientId
    }
}

/// Host half of the OPA2 state machine, driven through the Rust C ABI.
public final class PairingV2Server {
    private var context: OpaquePointer?

    /// - Parameters:
    ///   - pin: the current 6-digit PIN. Never logged.
    ///   - binding: SHA-256 of this host's own leaf certificate (`Hs`).
    public init(pin: String, binding: Data) throws {
        guard pairingPinIsValid(pin), binding.count == 32 else {
            throw PairingV2Error.invalidArgument
        }
        let created: OpaquePointer? = pin.withCString { pinPointer in
            binding.withUnsafeBytes { raw in
                guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                    return nil
                }
                return pair_v2_server_new(pinPointer, base)
            }
        }
        guard let created else { throw PairingV2Error.contextUnavailable }
        context = created
    }

    deinit {
        if let context {
            pair_v2_ctx_free(context)
        }
    }

    /// Parses the client hello and returns the `OPA2` server reply.
    public func reply(to hello: Data) throws -> Data {
        // Validate before the FFI call so a hostile length cannot reach the core
        // as a slice range; the core re-checks, this is defence in depth.
        _ = try PairingV2ClientHello(frame: hello)
        var output = [UInt8](repeating: 0, count: PairingV2Limits.serverReplyLength)
        defer { SecureBytes.wipe(&output) }
        var length = 0
        let status = hello.withUnsafeBytes { frame -> Int32 in
            guard let base = frame.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                return PAIR_V2_INVALID
            }
            return pair_v2_server_reply(context, base, frame.count, &output, output.count, &length)
        }
        try check(status)
        guard length == PairingV2Limits.serverReplyLength else { throw PairingV2Error.wrongState }
        return Data(output)
    }

    /// Verifies `OPC2` and returns `OPS2`, the token to store for this client and
    /// the client id it belongs to.
    public func verify(clientConfirm: Data) throws -> PairingV2Verified {
        guard clientConfirm.count == PairingV2Limits.confirmLength else {
            if let reason = PairingV2Frames.abortReason(clientConfirm) {
                throw PairingV2FrameError.abort(reason, detail: 0)
            }
            throw PairingV2FrameError.truncated(
                expected: PairingV2Limits.confirmLength, actual: clientConfirm.count)
        }
        var confirm = [UInt8](repeating: 0, count: PairingV2Limits.confirmLength)
        var tokenBytes = [UInt8](repeating: 0, count: PairingV2Limits.tokenLength)
        // NUL-terminated client id plus room for the widest legal value.
        var clientIdBytes = [CChar](repeating: 0, count: PairingV2Limits.maxClientIdLength + 1)
        defer {
            SecureBytes.wipe(&confirm)
            SecureBytes.wipe(&tokenBytes)
        }
        var length = 0
        let status = clientConfirm.withUnsafeBytes { frame -> Int32 in
            guard let base = frame.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                return PAIR_V2_INVALID
            }
            return tokenBytes.withUnsafeMutableBufferPointer { token in
                pair_v2_server_verify(
                    context, base, frame.count, &confirm, confirm.count, &length,
                    token.baseAddress, &clientIdBytes, clientIdBytes.count)
            }
        }
        try check(status)
        guard length == PairingV2Limits.confirmLength else { throw PairingV2Error.wrongState }
        let idBytes = clientIdBytes.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }
        guard idBytes.allSatisfy({ $0 >= 0x21 && $0 <= 0x7e }),
            let clientId = String(bytes: idBytes, encoding: .utf8),
            pairingClientIdIsValid(clientId)
        else {
            throw PairingV2Error.wrongState
        }
        return PairingV2Verified(
            confirm: Data(confirm), token: try PairingToken(bytes: Data(tokenBytes)),
            clientId: clientId)
    }

    private func check(_ status: Int32) throws {
        guard status != PAIR_V2_OK else { return }
        throw PairingV2Error(status: status)
    }
}

/// Exactly 6 ASCII digits, like `validate_pin` in the Rust core.
public func pairingPinIsValid(_ pin: String) -> Bool {
    pin.count == 6 && pin.utf8.allSatisfy { $0 >= 0x30 && $0 <= 0x39 }
}

/// 1...64 printable ASCII bytes, like `validate_client_id` in the Rust core.
public func pairingClientIdIsValid(_ clientId: String) -> Bool {
    let count = clientId.utf8.count
    return count >= 1 && count <= PairingV2Limits.maxClientIdLength
        && clientId.utf8.allSatisfy { $0 >= 0x21 && $0 <= 0x7e }
}
