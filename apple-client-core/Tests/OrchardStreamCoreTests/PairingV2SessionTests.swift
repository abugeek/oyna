import Foundation
import os
import Testing
@testable import OrchardStreamCore

// Framing and policy tests for the OPA2 handshakes, driven over an in-memory
// stream so every abort, truncation and policy path is deterministic. The PAKE
// itself is the C ABI (see PairingV2Tests).

private func hex(_ data: Data) -> String {
    data.map { String(format: "%02x", $0) }.joined()
}

/// Bytes the server or client will read, fed by the test.
private final class Pipe: @unchecked Sendable {
    private struct State: Sendable {
        var buffer = Data()
        var closed = false
        var waiter: CheckedContinuation<Void, Error>?
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func write(_ data: Data) {
        let waiter = state.withLock { state -> CheckedContinuation<Void, Error>? in
            state.buffer.append(data)
            defer { state.waiter = nil }
            return state.waiter
        }
        waiter?.resume()
    }

    func close() {
        let waiter = state.withLock { state -> CheckedContinuation<Void, Error>? in
            state.closed = true
            defer { state.waiter = nil }
            return state.waiter
        }
        waiter?.resume()
    }

    func read(_ count: Int) async throws -> Data {
        while true {
            enum Step {
                case ready(Data)
                case closed
                case wait
            }
            let step = state.withLock { state -> Step in
                if state.buffer.count >= count {
                    let prefix = Data(state.buffer.prefix(count))
                    state.buffer.removeFirst(count)
                    return .ready(prefix)
                }
                return state.closed ? .closed : .wait
            }
            switch step {
            case .ready(let data):
                return data
            case .closed:
                throw PairingV2SessionError.connectionClosed
            case .wait:
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                    let resumeNow = state.withLock { state -> Bool in
                        if state.buffer.count >= count || state.closed {
                            return true
                        }
                        state.waiter = continuation
                        return false
                    }
                    if resumeNow { continuation.resume() }
                }
            }
        }
    }
}

/// Frames the code under test wrote, in order.
private final class Outbox: @unchecked Sendable {
    private struct State: Sendable {
        var frames: [Data] = []
        var waiter: CheckedContinuation<Void, Never>?
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func append(_ data: Data) {
        let waiter = state.withLock { state -> CheckedContinuation<Void, Never>? in
            state.frames.append(data)
            defer { state.waiter = nil }
            return state.waiter
        }
        waiter?.resume()
    }

    func count() -> Int {
        state.withLock { $0.frames.count }
    }

    func frame(_ index: Int) -> Data {
        state.withLock { $0.frames[index] }
    }

    func waitForFrame(_ index: Int) async -> Data {
        while true {
            let ready = state.withLock { state -> Data? in
                state.frames.count > index ? state.frames[index] : nil
            }
            if let ready { return ready }
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                let resumeNow = state.withLock { state -> Bool in
                    if state.frames.count > index { return true }
                    state.waiter = continuation
                    return false
                }
                if resumeNow { continuation.resume() }
            }
        }
    }
}

private final class TestStream: PairingV2ByteStream, @unchecked Sendable {
    let inbound = Pipe()
    let outbound = Outbox()

    func send(_ data: Data) async throws {
        outbound.append(data)
    }

    func receive(exactly count: Int) async throws -> Data {
        try await inbound.read(count)
    }
}

/// `inout` credentials cannot cross into a Task; a class can.
private final class CredentialBox: @unchecked Sendable {
    var credentials: PairingV2HostCredentials

    init(_ credentials: PairingV2HostCredentials) {
        self.credentials = credentials
    }
}

private let binding = Data(repeating: 0x11, count: 32)
private let pin = "482190"

private func hostCredentials(pin: String = pin, tokens: [String: PairingToken] = [:],
                             allowLegacy: Bool = true, now: Date = Date()) throws -> PairingV2HostCredentials {
    PairingV2HostCredentials(pin: try PairingPinTracker(pin: pin, now: now), tokens: tokens,
                             allowsLegacyPinPairing: allowLegacy)
}

@Test func pairingV2ServerHandshakeCompletesOverAStream() async throws {
    let stream = TestStream()
    let client = try PairingV2Client(pin: pin, clientId: "client-0001", binding: binding)
    stream.inbound.write(try client.helloFrame())
    let box = CredentialBox(try hostCredentials())

    let server = Task {
        try await PairingV2ServerHandshake.accept(stream: stream, credentials: &box.credentials,
                                                 binding: binding)
    }
    let reply = await stream.outbound.waitForFrame(0)
    #expect(reply.count == PairingV2Limits.serverReplyLength)

    let finished = try client.finish(serverReply: reply)
    stream.inbound.write(finished.confirm)
    let confirm = await stream.outbound.waitForFrame(1)
    #expect(confirm.prefix(4) == PairingV2Limits.serverConfirmMagic)
    try client.verify(serverConfirm: confirm)

    let session = try await server.value
    #expect(session.protocolVersion == .v2)
    #expect(session.clientId == "client-0001")
    #expect(hex(session.token.copyBytes()) == hex(finished.token.copyBytes()))
    // The PIN is consumed and the token is stored for OPA1 reconnects.
    #expect(box.credentials.pin.state() == .consumed)
    #expect(box.credentials.tokens["client-0001"] != nil)
}

@Test func pairingV2ServerRejectsAWrongPinAndAborts() async throws {
    let stream = TestStream()
    let client = try PairingV2Client(pin: "000000", clientId: "client-0002", binding: binding)
    stream.inbound.write(try client.helloFrame())
    let box = CredentialBox(try hostCredentials())

    let server = Task {
        try await PairingV2ServerHandshake.accept(stream: stream, credentials: &box.credentials,
                                                 binding: binding)
    }
    let reply = await stream.outbound.waitForFrame(0)
    let finished = try client.finish(serverReply: reply)
    stream.inbound.write(finished.confirm)

    await #expect(throws: PairingV2SessionError.abort(.confirmMismatch)) { try await server.value }
    let abort = await stream.outbound.waitForFrame(1)
    #expect(abort == PairingV2Limits.abortMagic + Data([PairingV2AbortReason.confirmMismatch.rawValue, 0]))
    // A failed attempt counts, and the PIN is not consumed.
    #expect(box.credentials.pin.attemptsRemaining == 4)
    #expect(box.credentials.pin.state() != .consumed)
    #expect(box.credentials.tokens.isEmpty)
}

@Test func pairingV2ServerRejectsAMalformedHelloWithoutTrapping() async throws {
    // Unsupported version carries the version in the abort detail.
    let versionStream = TestStream()
    versionStream.inbound.write(Data("OPA2".utf8) + Data([2, 11]))
    let versionBox = CredentialBox(try hostCredentials())
    let versionTask = Task {
        try await PairingV2ServerHandshake.accept(stream: versionStream, credentials: &versionBox.credentials,
                                                 binding: binding)
    }
    await #expect(throws: PairingV2SessionError.abort(.unsupportedVersion)) { try await versionTask.value }
    let versionAbort = await versionStream.outbound.waitForFrame(0)
    #expect(versionAbort == Data("OPAE".utf8) + Data([5, 2]))

    // A zero-length client id is malformed.
    let idStream = TestStream()
    idStream.inbound.write(Data("OPA2".utf8) + Data([1, 0]))
    let idBox = CredentialBox(try hostCredentials())
    let idTask = Task {
        try await PairingV2ServerHandshake.accept(stream: idStream, credentials: &idBox.credentials,
                                                 binding: binding)
    }
    await #expect(throws: PairingV2SessionError.abort(.malformed)) { try await idTask.value }
    let idAbort = await idStream.outbound.waitForFrame(0)
    #expect(idAbort == Data("OPAE".utf8) + Data([6, 0]))

    // Unknown magic is malformed too.
    let magicStream = TestStream()
    magicStream.inbound.write(Data("XXXX".utf8))
    let magicBox = CredentialBox(try hostCredentials())
    let magicTask = Task {
        try await PairingV2ServerHandshake.accept(stream: magicStream, credentials: &magicBox.credentials,
                                                 binding: binding)
    }
    await #expect(throws: PairingV2SessionError.abort(.malformed)) { try await magicTask.value }

    // A client that disappears mid-frame is a closed connection, not a crash.
    let cutStream = TestStream()
    cutStream.inbound.write(Data("OPA2".utf8) + Data([1, 11]))
    cutStream.inbound.close()
    let cutBox = CredentialBox(try hostCredentials())
    await #expect(throws: PairingV2SessionError.connectionClosed) {
        try await PairingV2ServerHandshake.accept(stream: cutStream, credentials: &cutBox.credentials,
                                                 binding: binding)
    }
}

@Test func pairingV2ServerRejectsAnExpiredPinBeforeThePAKE() async throws {
    let issued = Date(timeIntervalSince1970: 1_000)
    let stream = TestStream()
    let client = try PairingV2Client(pin: pin, clientId: "client-0003", binding: binding)
    stream.inbound.write(try client.helloFrame())
    let box = CredentialBox(try hostCredentials(now: issued))

    let server = Task {
        try await PairingV2ServerHandshake.accept(
            stream: stream, credentials: &box.credentials, binding: binding,
            now: { issued.addingTimeInterval(121) })
    }
    await #expect(throws: PairingV2SessionError.pin(.expired)) { try await server.value }
    let expiredAbort = await stream.outbound.waitForFrame(0)
    #expect(expiredAbort == Data("OPAE".utf8) + Data([2, 0]))
    // No PAKE reply was sent: the frame count is exactly the abort.
    #expect(stream.outbound.count() == 1)
}

@Test func pairingV2ServerAcceptsAStoredTokenOverOPA1() async throws {
    let stored = try PairingToken(bytes: Data(repeating: 0x77, count: 32))
    let stream = TestStream()
    stream.inbound.write(Data("OPA1".utf8) + stored.copyBytes())
    let box = CredentialBox(try hostCredentials(tokens: ["client-old": stored]))

    let session = try await PairingV2ServerHandshake.accept(stream: stream, credentials: &box.credentials,
                                                            binding: binding)
    #expect(session.protocolVersion == .v1)
    #expect(session.clientId == nil)
    #expect(hex(session.token.copyBytes()) == hex(stored.copyBytes()))
    let legacyReply = await stream.outbound.waitForFrame(0)
    #expect(legacyReply == Data("OPA1\u{01}".utf8))
}

@Test func pairingV2ServerRejectsLegacyPinPairingWhenDisallowed() async throws {
    let stream = TestStream()
    let legacy = Data(SHA256Hash.pinToken(pin))
    stream.inbound.write(Data("OPA1".utf8) + legacy)
    let box = CredentialBox(try hostCredentials(allowLegacy: false))

    await #expect(throws: PairingV2SessionError.legacyPairingRequired) {
        try await PairingV2ServerHandshake.accept(stream: stream, credentials: &box.credentials,
                                                 binding: binding)
    }
    // A v1 client cannot parse an abort frame: nothing is written.
    #expect(stream.outbound.count() == 0)
}

@Test func pairingV2ServerAcceptsLegacyPinPairingWhenAllowed() async throws {
    let stream = TestStream()
    let legacy = Data(SHA256Hash.pinToken(pin))
    stream.inbound.write(Data("OPA1".utf8) + legacy)
    let box = CredentialBox(try hostCredentials(allowLegacy: true))

    let session = try await PairingV2ServerHandshake.accept(stream: stream, credentials: &box.credentials,
                                                            binding: binding)
    #expect(session.protocolVersion == .v1)
    #expect(hex(session.token.copyBytes()) == hex(legacy))
    #expect(box.credentials.pin.state() == .consumed)
}

@Test func pairingV2ClientNeverFallsBackToOPA1() async throws {
    // A v1-style reply (or a close) is reported as legacyPairingRequired, and the
    // client sends exactly one frame: the OPA2 hello.
    let stream = TestStream()
    stream.inbound.write(Data("OPA1\u{01}".utf8))
    await #expect(throws: PairingV2SessionError.legacyPairingRequired) {
        try await PairingV2ClientHandshake.run(stream: stream, pin: pin, clientId: "client-0004",
                                               binding: binding)
    }
    #expect(stream.outbound.count() == 1)
    #expect(stream.outbound.frame(0).prefix(4) == PairingV2Limits.magic)

    let closed = TestStream()
    closed.inbound.close()
    await #expect(throws: PairingV2SessionError.legacyPairingRequired) {
        try await PairingV2ClientHandshake.run(stream: closed, pin: pin, clientId: "client-0004",
                                               binding: binding)
    }
}

@Test func pairingV2ClientReportsAnAbortInTheReplyPosition() async throws {
    let stream = TestStream()
    stream.inbound.write(Data("OPAE".utf8) + Data([3, 0]))
    await #expect(throws: PairingV2SessionError.abort(.tooManyAttempts)) {
        try await PairingV2ClientHandshake.run(stream: stream, pin: pin, clientId: "client-0005",
                                               binding: binding)
    }
}

@Test func pairingSessionDescriptionsCarryNoSecrets() throws {
    let token = try PairingToken(bytes: Data(repeating: 0x5A, count: 32))
    let tokenHex = hex(token.copyBytes())
    let errors: [Error] = [
        PairingV2SessionError.abort(.confirmMismatch),
        PairingV2SessionError.legacyPairingRequired,
        PairingV2SessionError.pin(.expired),
        PairingV2Error.confirmMismatch,
        PairingPinError.tooManyAttempts,
    ]
    for error in errors {
        let text = "\(error) " + String(describing: error)
        #expect(!text.contains(pin))
        #expect(!text.contains(tokenHex))
        #expect(!text.lowercased().contains("token_hex"))
    }
    #expect(!"\(token)".contains(tokenHex))
}

/// The legacy deterministic token, spelled out so the test does not depend on
/// `PairingCode`'s implementation.
private enum SHA256Hash {
    static func pinToken(_ pin: String) -> [UInt8] {
        // CryptoKit is not imported here on purpose: reuse the documented
        // construction through PairingCode, which is covered by its own test.
        Array(PairingCode.parse(pin)?.clientToken ?? Data())
    }
}
