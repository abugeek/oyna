import CryptoKit
import Foundation
import Network

/// A byte stream that OPA2 can be framed over. `NWConnection` is the production
/// implementation; tests drive the handshakes with a scripted stream.
///
/// The protocol is deliberately narrow: `receive(exactly:)` returns exactly the
/// requested number of bytes or throws, so no frame parser ever sees a partial
/// frame.
public protocol PairingV2ByteStream: AnyObject {
    func send(_ data: Data) async throws
    func receive(exactly count: Int) async throws -> Data
}

/// Why a pairing connection failed before or during OPA2.
public enum PairingV2SessionError: Error, Equatable, Sendable, CustomStringConvertible {
    case timedOut
    case connectionClosed
    /// The peer closed before an OPA2 reply, or answered with an OPA1 magic: it
    /// may only support legacy pairing. Never fall back to OPA1 without asking
    /// the user (design 2.8).
    case legacyPairingRequired
    case abort(PairingV2AbortReason)
    case protocolViolation(String)
    case pin(PairingPinError)

    public var description: String {
        switch self {
        case .timedOut: return "pairing timed out"
        case .connectionClosed: return "the host closed the pairing connection"
        case .legacyPairingRequired: return "this host may only support legacy pairing"
        case .abort(let reason): return "the host aborted pairing (\(reason))"
        case .protocolViolation(let detail): return "pairing protocol violation: \(detail)"
        case .pin(let error): return error.description
        }
    }
}

public enum PairingV2Protocol: String, Sendable {
    case v1
    case v2
}

/// What a completed pairing produced.
public struct PairingV2Session: Sendable {
    public let protocolVersion: PairingV2Protocol
    public let token: PairingToken
    /// Nil for a legacy OPA1 reconnect: the old handshake carries no client id.
    public let clientId: String?

    public init(protocolVersion: PairingV2Protocol, token: PairingToken, clientId: String?) {
        self.protocolVersion = protocolVersion
        self.token = token
        self.clientId = clientId
    }
}

/// Drives the client half of OPA2 over a byte stream.
public enum PairingV2ClientHandshake {
    /// Sends the client hello, consumes the server reply and confirmation, and
    /// returns the new long-term token.
    ///
    /// A peer that closes, or sends an `OPA1` magic, yields
    /// `.legacyPairingRequired`; this function never attempts OPA1 itself, so an
    /// active attacker cannot force a downgrade.
    public static func run(stream: PairingV2ByteStream, pin: String, clientId: String,
                           binding: Data) async throws -> PairingToken {
        let client: PairingV2Client
        do {
            client = try PairingV2Client(pin: pin, clientId: clientId, binding: binding)
        } catch {
            throw PairingV2SessionError.protocolViolation("could not start pairing")
        }
        try await stream.send(try client.helloFrame())

        let magic: Data
        do {
            magic = try await stream.receive(exactly: 4)
        } catch PairingV2SessionError.connectionClosed {
            // Closed before an OPA2 reply: the host is older than pairing v2.
            throw PairingV2SessionError.legacyPairingRequired
        }
        if magic == PairingV2Limits.legacyMagic {
            throw PairingV2SessionError.legacyPairingRequired
        }
        if magic == PairingV2Limits.abortMagic {
            let detail = try await stream.receive(exactly: 2)
            let reason = PairingV2AbortReason(rawValue: detail[detail.startIndex])
            throw PairingV2SessionError.abort(reason ?? .malformed)
        }
        guard magic == PairingV2Limits.magic else {
            throw PairingV2SessionError.protocolViolation("unexpected server reply magic")
        }
        let replyTail = try await stream.receive(exactly: PairingV2Limits.serverReplyLength - 4)
        let finished: (confirm: Data, token: PairingToken)
        do {
            finished = try client.finish(serverReply: magic + replyTail)
        } catch {
            throw PairingV2SessionError.protocolViolation("server reply rejected")
        }
        try await stream.send(finished.confirm)
        // The host answers with OPS2, or aborts when the confirmation failed (a
        // wrong PIN or a certificate swap). Read the magic first so an abort is
        // reported as such instead of hanging on a 36-byte read.
        let confirmMagic: Data
        do {
            confirmMagic = try await stream.receive(exactly: 4)
        } catch PairingV2SessionError.connectionClosed {
            throw PairingV2SessionError.abort(.confirmMismatch)
        }
        if confirmMagic == PairingV2Limits.abortMagic {
            let detail = try await stream.receive(exactly: 2)
            let reason = PairingV2AbortReason(rawValue: detail[detail.startIndex])
            throw PairingV2SessionError.abort(reason ?? .malformed)
        }
        guard confirmMagic == PairingV2Limits.serverConfirmMagic else {
            throw PairingV2SessionError.protocolViolation("unexpected server confirmation magic")
        }
        let confirmTail = try await stream.receive(exactly: PairingV2Limits.confirmLength - 4)
        do {
            try client.verify(serverConfirm: confirmMagic + confirmTail)
        } catch {
            // The host accepted our confirmation but its own does not verify:
            // a wrong PIN on a confused peer, or a man in the middle.
            throw PairingV2SessionError.abort(.confirmMismatch)
        }
        return finished.token
    }
}

/// The host's pairing state: one PIN plus the tokens enrolled by earlier v2 runs.
public struct PairingV2HostCredentials: Sendable {
    public var pin: PairingPinTracker
    /// Tokens accepted for OPA1 reconnects, keyed by client id.
    public var tokens: [String: PairingToken]
    /// Legacy OPA1 *PIN* pairing (`SHA-256(pin)` token). Default on, per the
    /// design; flip it off once every port ships.
    public var allowsLegacyPinPairing: Bool

    public init(pin: PairingPinTracker, tokens: [String: PairingToken] = [:],
                allowsLegacyPinPairing: Bool = true) {
        self.pin = pin
        self.tokens = tokens
        self.allowsLegacyPinPairing = allowsLegacyPinPairing
    }

    /// The stored token a legacy client presented, if it is one we enrolled.
    public func accepts(token: Data) -> PairingToken? {
        for stored in tokens.values where PairingConstantTime.equal(stored.copyBytes(), token) {
            return stored
        }
        return nil
    }
}

/// Constant-time comparison for secrets. Lengths are public here (both sides are
/// 32 bytes), so only the body must avoid an early exit.
public enum PairingConstantTime {
    public static func equal(_ lhs: Data, _ rhs: Data) -> Bool {
        TLSParameters.constantTimeEqual(lhs, rhs)
    }
}

/// Drives the host half: magic negotiation, OPA2 or the legacy OPA1 handshake,
/// PIN policy and token storage.
///
/// `peers` is the client address, used by the caller's log line; this type never
/// logs the PIN, the token or a PAKE message.
public enum PairingV2ServerHandshake {
    /// - Parameters:
    ///   - binding: SHA-256 of this host's own leaf certificate.
    ///   - now: injected so tests can expire the PIN.
    public static func accept(stream: PairingV2ByteStream,
                              credentials: inout PairingV2HostCredentials,
                              binding: Data,
                              now: @escaping @Sendable () -> Date = { Date() }) async throws -> PairingV2Session {
        let magic = try await stream.receive(exactly: 4)
        if magic == PairingV2Limits.magic {
            return try await acceptV2(stream: stream, credentials: &credentials,
                                      binding: binding, now: now)
        }
        if magic == PairingV2Limits.legacyMagic {
            return try await acceptV1(stream: stream, credentials: &credentials, now: now)
        }
        try await sendAbort(stream, .malformed)
        throw PairingV2SessionError.abort(.malformed)
    }

    private static func acceptV2(stream: PairingV2ByteStream,
                                 credentials: inout PairingV2HostCredentials,
                                 binding: Data,
                                 now: @escaping @Sendable () -> Date) async throws -> PairingV2Session {
        // "OPA2" is consumed; the hello continues with version, id length, id and
        // the 48-byte step-1 point.
        let header = try await stream.receive(exactly: 2)
        let version = header[header.startIndex]
        guard version == PairingV2Limits.version else {
            try await sendAbort(stream, .unsupportedVersion, detail: version)
            throw PairingV2SessionError.abort(.unsupportedVersion)
        }
        let idLength = Int(header[header.startIndex + 1])
        guard idLength >= 1, idLength <= PairingV2Limits.maxClientIdLength else {
            try await sendAbort(stream, .malformed)
            throw PairingV2SessionError.abort(.malformed)
        }
        let idAndPake = try await stream.receive(exactly: idLength + PairingV2Limits.pakeStep1Length)
        let hello = PairingV2Limits.magic + header + idAndPake
        do {
            _ = try PairingV2ClientHello(frame: hello)
        } catch PairingV2FrameError.unsupportedVersion(let found) {
            try await sendAbort(stream, .unsupportedVersion, detail: found)
            throw PairingV2SessionError.abort(.unsupportedVersion)
        } catch {
            try await sendAbort(stream, .malformed)
            throw PairingV2SessionError.abort(.malformed)
        }

        // Reject an expired, consumed or locked-out PIN before the PAKE runs.
        do {
            try credentials.pin.beginAttempt(now: now())
        } catch let error as PairingPinError {
            switch error {
            case .expired, .consumed:
                try await sendAbort(stream, .pinExpired)
            case .tooManyAttempts:
                try await sendAbort(stream, .tooManyAttempts)
            case .invalidPin:
                try await sendAbort(stream, .malformed)
            }
            throw PairingV2SessionError.pin(error)
        }

        let server: PairingV2Server
        let reply: Data
        do {
            server = try PairingV2Server(pin: credentials.pin.pin, binding: binding)
            reply = try server.reply(to: hello)
        } catch {
            try await sendAbort(stream, .malformed)
            throw PairingV2SessionError.protocolViolation("could not answer the PAKE")
        }
        try await stream.send(reply)

        let confirm = try await stream.receive(exactly: PairingV2Limits.confirmLength)
        do {
            let verified = try server.verify(clientConfirm: confirm)
            // Only now does the host commit: the client proved it knows the PIN.
            credentials.pin.recordSuccess()
            try await stream.send(verified.confirm)
            credentials.tokens[verified.clientId] = verified.token
            return PairingV2Session(protocolVersion: .v2, token: verified.token,
                                    clientId: verified.clientId)
        } catch {
            // A wrong PIN and a certificate swap land here together; the host
            // cannot tell them apart, which is the point.
            try? await sendAbort(stream, .confirmMismatch)
            do {
                try credentials.pin.recordFailure(now: now())
            } catch {
                try? await sendAbort(stream, .tooManyAttempts)
                throw PairingV2SessionError.pin(.tooManyAttempts)
            }
            throw PairingV2SessionError.abort(.confirmMismatch)
        }
    }

    private static func acceptV1(stream: PairingV2ByteStream,
                                 credentials: inout PairingV2HostCredentials,
                                 now: @escaping @Sendable () -> Date) async throws -> PairingV2Session {
        let token = try await stream.receive(exactly: 32)
        if let stored = credentials.accepts(token: token) {
            try await stream.send(Data("OPA1\u{01}".utf8))
            return PairingV2Session(protocolVersion: .v1, token: stored, clientId: nil)
        }
        // A v1 client cannot parse an abort frame, so a rejection is a closed
        // connection: send nothing.
        guard credentials.allowsLegacyPinPairing else {
            throw PairingV2SessionError.legacyPairingRequired
        }
        do {
            try credentials.pin.beginAttempt(now: now())
        } catch let error as PairingPinError {
            throw PairingV2SessionError.pin(error)
        }
        let expected = Data(SHA256.hash(data: Data(("orchardpane-token-pin:" + credentials.pin.pin).utf8)))
        guard PairingConstantTime.equal(expected, token) else {
            do {
                try credentials.pin.recordFailure(now: now())
            } catch {
                throw PairingV2SessionError.pin(.tooManyAttempts)
            }
            throw PairingV2SessionError.abort(.confirmMismatch)
        }
        credentials.pin.recordSuccess()
        try await stream.send(Data("OPA1\u{01}".utf8))
        return PairingV2Session(protocolVersion: .v1, token: try PairingToken(bytes: expected),
                                clientId: nil)
    }

    private static func sendAbort(_ stream: PairingV2ByteStream,
                                  _ reason: PairingV2AbortReason,
                                  detail: UInt8 = 0) async throws {
        try await stream.send(PairingV2Limits.abortMagic + Data([reason.rawValue, detail]))
    }
}

/// `NWConnection` as a pairing byte stream.
///
/// An actor because the handshake reads from several `async` frames while the
/// connection delivers chunks on its own queue; the buffer is only touched here.
public actor NWConnectionPairingStream: PairingV2ByteStream {
    /// `NWConnection` is thread-safe and delivers its callbacks on the queue
    /// passed to `start`; the box only lets a `Sendable` closure hold it
    /// (justified `@unchecked Sendable`).
    private final class ConnectionBox: @unchecked Sendable {
        let connection: NWConnection

        init(_ connection: NWConnection) {
            self.connection = connection
        }
    }

    private let box: ConnectionBox
    private let queue: DispatchQueue
    private let timeout: TimeInterval
    private var buffer = Data()

    public init(connection: NWConnection, queue: DispatchQueue, timeout: TimeInterval) {
        box = ConnectionBox(connection)
        self.queue = queue
        self.timeout = timeout
    }

    public func send(_ data: Data) async throws {
        let box = box
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            box.connection.send(content: data, completion: .contentProcessed { error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume()
                }
            })
        }
    }

    public func receive(exactly count: Int) async throws -> Data {
        guard count > 0, count <= PairingV2Limits.clientHelloMax else {
            throw PairingV2SessionError.protocolViolation("bad read length")
        }
        while buffer.count < count {
            buffer.append(try await receiveChunk())
        }
        let prefix = Data(buffer.prefix(count))
        buffer.removeFirst(count)
        return prefix
    }

    private func receiveChunk() async throws -> Data {
        let box = box
        let once = ReceiveOnce()
        return try await withCheckedThrowingContinuation { continuation in
            once.arm(continuation)
            queue.asyncAfter(deadline: .now() + timeout) {
                if once.resume(.failure(PairingV2SessionError.timedOut)) {
                    // Fail the pending read by tearing the connection down; the
                    // caller owns the error path.
                    box.connection.cancel()
                }
            }
            box.connection.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { data, _, complete, error in
                if let error {
                    _ = once.resume(.failure(error))
                } else if let data, !data.isEmpty {
                    _ = once.resume(.success(data))
                } else if complete {
                    _ = once.resume(.failure(PairingV2SessionError.connectionClosed))
                } else {
                    _ = once.resume(.failure(PairingV2SessionError.connectionClosed))
                }
            }
        }
    }

    /// Resumes exactly once: a late receive completion after a timeout is dropped.
    private final class ReceiveOnce: @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: CheckedContinuation<Data, Error>?
        private var finished = false

        func arm(_ continuation: CheckedContinuation<Data, Error>) {
            lock.lock()
            self.continuation = continuation
            lock.unlock()
        }

        @discardableResult
        func resume(_ result: Result<Data, Error>) -> Bool {
            lock.lock()
            defer { lock.unlock() }
            guard !finished, let continuation else { return false }
            finished = true
            self.continuation = nil
            continuation.resume(with: result)
            return true
        }
    }
}
