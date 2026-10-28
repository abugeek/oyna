import COrchardPairing
import CryptoKit
import Foundation
import Testing

@testable import OrchardStreamCore

// Step 1 of WS-03b: the C ABI is the only place CPace runs. These tests pin the
// constants, the framing, the status mapping and the key-schedule vector, so a
// Swift-side mistake cannot silently change the protocol.

private func hex(_ data: Data) -> String {
    data.map { String(format: "%02x", $0) }.joined()
}

@Test func pairingV2LimitsMatchTheCHeader() {
    #expect(Int32(PairingV2Limits.version) == PAIR_V2_VERSION)
    #expect(Int32(PairingV2Limits.maxClientIdLength) == PAIR_V2_MAX_CLIENT_ID_LEN)
    #expect(Int32(PairingV2Limits.clientHelloMax) == PAIR_V2_CLIENT_HELLO_MAX)
    #expect(Int32(PairingV2Limits.serverReplyLength) == PAIR_V2_SERVER_REPLY_LEN)
    #expect(Int32(PairingV2Limits.confirmLength) == PAIR_V2_CONFIRM_LEN)
    #expect(Int32(PairingV2Limits.tokenLength) == PAIR_V2_TOKEN_LEN)
    #expect(PairingV2Limits.clientHelloMax == 118)
    #expect(PairingV2Limits.serverReplyLength == 37)
    #expect(PairingV2Limits.confirmLength == 36)
}

@Test func pairingV2CABIRoundTrip() throws {
    let pin = "482190"
    let clientId = "client-0001"
    let binding = Data(repeating: 0x11, count: 32)

    let client = try PairingV2Client(pin: pin, clientId: clientId, binding: binding)
    let server = try PairingV2Server(pin: pin, binding: binding)

    let hello = try client.helloFrame()
    #expect(hello.count == 6 + clientId.utf8.count + 48)
    #expect(hello.prefix(4) == Data("OPA2".utf8))
    #expect(hello[4] == 1)
    #expect(Int(hello[5]) == clientId.utf8.count)

    let reply = try server.reply(to: hello)
    #expect(reply.count == 37)
    #expect(reply.prefix(4) == Data("OPA2".utf8))

    let clientFinish = try client.finish(serverReply: reply)
    #expect(clientFinish.confirm.count == 36)
    #expect(clientFinish.confirm.prefix(4) == Data("OPC2".utf8))

    let serverFinish = try server.verify(clientConfirm: clientFinish.confirm)
    #expect(serverFinish.confirm.prefix(4) == Data("OPS2".utf8))
    #expect(serverFinish.clientId == clientId)
    #expect(hex(serverFinish.token.copyBytes()) == hex(clientFinish.token.copyBytes()))

    try client.verify(serverConfirm: serverFinish.confirm)
}

@Test func pairingV2WrongPinIsRejected() throws {
    let binding = Data(repeating: 0x22, count: 32)
    let client = try PairingV2Client(pin: "000000", clientId: "client-0002", binding: binding)
    let server = try PairingV2Server(pin: "482190", binding: binding)
    let hello = try client.helloFrame()
    let reply = try server.reply(to: hello)
    let finished = try client.finish(serverReply: reply)
    #expect(throws: PairingV2Error.confirmMismatch) {
        _ = try server.verify(clientConfirm: finished.confirm)
    }
}

@Test func pairingV2CertificateSwapChangesTheBinding() throws {
    // The host's own certificate hash and the one the client saw differ: the
    // confirmations cannot match even with the right PIN.
    let hostBinding = Data(repeating: 0xAA, count: 32)
    let mitmBinding = Data(repeating: 0xBB, count: 32)
    let client = try PairingV2Client(pin: "482190", clientId: "client-0003", binding: mitmBinding)
    let server = try PairingV2Server(pin: "482190", binding: hostBinding)
    let hello = try client.helloFrame()
    let reply = try server.reply(to: hello)
    let finished = try client.finish(serverReply: reply)
    #expect(throws: PairingV2Error.confirmMismatch) {
        _ = try server.verify(clientConfirm: finished.confirm)
    }
}

@Test func pairingV2RejectsMalformedFrames() throws {
    let binding = Data(repeating: 0x11, count: 32)
    let client = try PairingV2Client(pin: "482190", clientId: "client-0004", binding: binding)
    let hello = try client.helloFrame()

    // Bad magic.
    var badMagic = hello
    badMagic[0] = 0x58
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: badMagic) }
    // Truncated below the fixed header.
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: Data(hello.prefix(5))) }
    // Unsupported version.
    var badVersion = hello
    badVersion[4] = 2
    #expect(throws: PairingV2FrameError.unsupportedVersion(2)) { _ = try PairingV2ClientHello(frame: badVersion) }
    // Zero-length and over-long client ids.
    var noId = hello
    noId[5] = 0
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: noId) }
    var longId = hello
    longId[5] = 65
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: longId) }
    // A length that does not match the frame.
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: Data(hello.dropLast())) }
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: hello + Data([0])) }

    // A non-printable client id never becomes a String (and never reaches a log).
    var controlId = hello
    controlId[6] = 0x0a
    #expect(throws: PairingV2FrameError.self) { _ = try PairingV2ClientHello(frame: controlId) }

    // Abort frames carry a reason, never a secret.
    #expect(PairingV2Frames.abortReason(Data([0x4f, 0x50, 0x41, 0x45, 1, 0])) == .confirmMismatch)
    #expect(PairingV2Frames.abortReason(Data([0x4f, 0x50, 0x41, 0x45, 3, 0])) == .tooManyAttempts)
    #expect(PairingV2Frames.abortReason(Data([0x4f, 0x50, 0x41, 0x45, 9, 0])) == nil)
    #expect(PairingV2Frames.abortReason(Data([0x4f, 0x50, 0x41, 0x45, 1])) == nil)
    #expect(PairingV2Frames.isLegacy(Data("OPA1".utf8)))
    #expect(!PairingV2Frames.isLegacy(Data("OPA2".utf8)))

    // The C ABI rejects a truncated server reply instead of trapping.
    #expect(throws: PairingV2FrameError.self) { _ = try client.finish(serverReply: Data([0x4f, 0x50])) }
    #expect(throws: PairingV2FrameError.self) { _ = try client.verify(serverConfirm: Data()) }
}

@Test func pairingV2RejectsInvalidArgumentsBeforeTheFFI() {
    let binding = Data(repeating: 0x11, count: 32)
    #expect(throws: PairingV2Error.invalidArgument) {
        _ = try PairingV2Client(pin: "12345", clientId: "client-0001", binding: binding)
    }
    #expect(throws: PairingV2Error.invalidArgument) {
        _ = try PairingV2Client(pin: "abcdef", clientId: "client-0001", binding: binding)
    }
    #expect(throws: PairingV2Error.invalidArgument) {
        _ = try PairingV2Client(pin: "482190", clientId: "", binding: binding)
    }
    #expect(throws: PairingV2Error.invalidArgument) {
        _ = try PairingV2Client(pin: "482190", clientId: String(repeating: "x", count: 65), binding: binding)
    }
    #expect(throws: PairingV2Error.invalidArgument) {
        _ = try PairingV2Client(pin: "482190", clientId: "client 1", binding: binding)
    }
    #expect(throws: PairingV2Error.invalidArgument) {
        _ = try PairingV2Client(pin: "482190", clientId: "client-0001", binding: Data(repeating: 0, count: 31))
    }
}

@Test func pairingV2TokenAndErrorsAreRedacted() throws {
    let token = try PairingToken(bytes: Data(repeating: 0xAB, count: 32))
    #expect(token.description == "<pairing token redacted>")
    #expect(!token.description.contains("ab"))
    #expect(!("\(token)" + String(describing: token)).contains("171"))
    // Status mapping never echoes a payload.
    #expect(PairingV2Error(status: PAIR_V2_CONFIRM_MISMATCH) == .confirmMismatch)
    #expect(PairingV2Error(status: PAIR_V2_PIN_POLICY) == .pinPolicy)
    #expect(!PairingV2Error.confirmMismatch.description.contains("482190"))
}

/// The key-schedule vector from section 2.7 of the design: context and transcript
/// lengths, then HKDF/HMAC over fixed `k1`/`k2`. The Rust core asserts the same
/// bytes in `key_schedule_matches_design_vector`; this pins the domain strings the
/// Swift side must not change and documents what the C ABI derives.
@Test func pairingV2GoldenKeyScheduleMatchesTheDesign() throws {
    let binding = Data(repeating: 0x11, count: 32)
    let clientId = "client-0001"
    let hostId = String(repeating: "11", count: 32)
    let pakeC = Data(repeating: 0x22, count: 48)
    let pakeS = Data(repeating: 0x33, count: 32)
    let k1 = Data(repeating: 0x44, count: 32)
    let k2 = Data(repeating: 0x55, count: 32)

    var context = Data("orchardpane-pair-v2 context".utf8)
    context.append(binding)
    context.append(UInt8(clientId.utf8.count))
    context.append(Data(clientId.utf8))
    context.append(UInt8(hostId.utf8.count))
    context.append(Data(hostId.utf8))
    #expect(context.count == 136)
    let expectedContext =
        "6f72636861726470616e652d706169722d763220636f6e746578741111111111"
        + "1111111111111111111111111111111111111111111111111111110b636c6965"
        + "6e742d3030303140313131313131313131313131313131313131313131313131"
        + "3131313131313131313131313131313131313131313131313131313131313131"
        + "3131313131313131"
    #expect(hex(context) == expectedContext)

    var transcript = Data("orchardpane-pair-v2 transcript".utf8)
    transcript.append(PairingV2Limits.version)
    transcript.append(UInt8(clientId.utf8.count))
    transcript.append(Data(clientId.utf8))
    transcript.append(UInt8(hostId.utf8.count))
    transcript.append(Data(hostId.utf8))
    transcript.append(binding)
    transcript.append(pakeC)
    transcript.append(pakeS)
    #expect(transcript.count == 220)
    // Section 2.7's hex block for the transcript has six stray `31` bytes where
    // the binding (0x11) starts; its own prk/K_c/K_s/token/confirm values match
    // this construction byte for byte, so the construction is the contract and the
    // hex block is a typo (reported to WS-03).
    let expectedTranscript =
        "6f72636861726470616e652d706169722d7632207472616e736372697074010b"
        + "636c69656e742d30303031403131313131313131313131313131313131313131"
        + "3131313131313131313131313131313131313131313131313131313131313131"
        + "3131313131313131313131311111111111111111111111111111111111111111"
        + "1111111111111111111111112222222222222222222222222222222222222222"
        + "2222222222222222222222222222222222222222222222222222222233333333"
        + "33333333333333333333333333333333333333333333333333333333"
    #expect(hex(transcript) == expectedTranscript)

    let prk = HKDF<SHA256>.extract(inputKeyMaterial: SymmetricKey(data: k1 + k2), salt: transcript)
    let prkBytes = prk.withUnsafeBytes { Data($0) }
    #expect(hex(prkBytes) == "38cd2097c53c54fcca3bfebf048849e7e2c2a2e8daf47b634408cf3de906faf2")

    func expand(_ label: String) -> Data {
        HKDF<SHA256>.expand(pseudoRandomKey: prk, info: Data(label.utf8), outputByteCount: 32)
            .withUnsafeBytes { Data($0) }
    }
    let clientKey = expand("orchardpane-pair-v2 client-confirm")
    let serverKey = expand("orchardpane-pair-v2 server-confirm")
    let token = expand("orchardpane-paired-token-v2")
    #expect(hex(clientKey) == "0e7cdf77fa8aa9ba86095d7f714f272fa82aacfffe7caca2340cd85ab81a0409")
    #expect(hex(serverKey) == "404338640965774d34afa81544fc23c0c1d637538dfe529a86f70dd4c825630d")
    #expect(hex(token) == "e7d3174612a1ccb477dcc4f1f07c1ac06da82a8c37d6769b2a47efedc7c19901")

    let confirmC = HMAC<SHA256>.authenticationCode(
        for: Data("client-confirm".utf8) + transcript, using: SymmetricKey(data: clientKey))
    let confirmS = HMAC<SHA256>.authenticationCode(
        for: Data("server-confirm".utf8) + transcript, using: SymmetricKey(data: serverKey))
    #expect(hex(Data(confirmC)) == "d02e89ebf41c8b9dfb69d01db6825ce87c119351dd43f4e2e01b514eb40bca3c")
    #expect(hex(Data(confirmS)) == "c35b6fb5e363dca614d4a65f04c9558943651987392ff6d99bee400ca8d18f56")
}

@Test func pairingPinIsSingleUseAndExpires() throws {
    let issued = Date(timeIntervalSince1970: 1_000)
    var tracker = try PairingPinTracker(pin: "482190", now: issued)
    #expect(tracker.state(now: issued) == .active(remaining: 5, expiresIn: 120))
    try tracker.beginAttempt(now: issued)
    tracker.recordSuccess()
    #expect(tracker.state(now: issued.addingTimeInterval(1)) == .consumed)
    #expect(throws: PairingPinError.consumed) { try tracker.beginAttempt(now: issued) }

    var expired = try PairingPinTracker(pin: "482190", now: issued)
    #expect(expired.state(now: issued.addingTimeInterval(120)) == .expired)
    #expect(throws: PairingPinError.expired) {
        try expired.beginAttempt(now: issued.addingTimeInterval(121))
    }
}

@Test func pairingPinRegeneratesAfterFiveFailures() throws {
    let now = Date(timeIntervalSince1970: 2_000)
    var tracker = try PairingPinTracker(pin: "482190", now: now)
    for attempt in 1...4 {
        try tracker.recordFailure(now: now)
        #expect(tracker.attemptsRemaining == UInt8(5 - attempt))
    }
    #expect(tracker.regenerations == 0)
    #expect(throws: PairingPinError.tooManyAttempts) { try tracker.recordFailure(now: now) }
    #expect(tracker.regenerations == 1)
    #expect(tracker.attemptsRemaining == 5)
    #expect(tracker.state(now: now) == .active(remaining: 5, expiresIn: 120))
    #expect((try? PairingPinTracker(pin: tracker.pin, now: now)) != nil)
}

@Test func randomPairingPinsAreSixDigits() {
    for _ in 0..<50 {
        let tracker = PairingPinTracker.random()
        #expect(pairingPinIsValid(tracker.pin))
        #expect(tracker.pin.count == 6)
        #expect(tracker.attemptsRemaining == 5)
    }
    #expect(!pairingPinIsValid("12345"))
    #expect(!pairingPinIsValid("1234567"))
    #expect(!pairingPinIsValid("12345 "))
    #expect(pairingPinIsValid("000000"))
    #expect(pairingClientIdIsValid("client-0001"))
    #expect(!pairingClientIdIsValid(""))
    #expect(!pairingClientIdIsValid("client\t0001"))
}
