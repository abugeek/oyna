// Pairing v2 interop harness (WS-03b), driven by scripts/pairing-interop.py.
//
// Speaks the same JSON line contract as the Rust examples:
//
//   pairing-interop host   --port 0 --pin 482190 --key-file PATH --clients-file PATH [--print-token]
//   pairing-interop client --host 127.0.0.1 --port N --pin 482190 --client-id ID [--print-token]
//
// The PIN is never printed. The token is printed only with --print-token, which
// the driver uses to compare the two sides. Localhost only, one connection, then
// exit: this is a test harness, not a host.

import CryptoKit
import Foundation
import Network
import OrchardStreamCore
import Security

private func jsonString(_ value: String) -> String {
    var out = "\""
    for character in value.unicodeScalars {
        switch character {
        case "\"": out += "\\\""
        case "\\": out += "\\\\"
        case "\n": out += "\\n"
        case "\r": out += "\\r"
        case "\t": out += "\\t"
        default:
            out.unicodeScalars.append(character.isASCII && character.value < 0x20 ? "?" : character)
        }
    }
    return out + "\""
}

private func hex(_ data: Data) -> String {
    data.map { String(format: "%02x", $0) }.joined()
}

private func emit(_ line: String) {
    print(line)
    fflush(stdout)
}

/// Resume-once continuation box: a timeout and a callback may race.
private final class Waiter: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Void, Error>?
    private var finished = false

    func arm(_ continuation: CheckedContinuation<Void, Error>) {
        lock.lock()
        self.continuation = continuation
        lock.unlock()
    }

    @discardableResult
    func resume(_ result: Result<Void, Error>) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard !finished, let continuation else { return false }
        finished = true
        self.continuation = nil
        continuation.resume(with: result)
        return true
    }
}

private func makeQueue(_ label: String) -> DispatchQueue {
    DispatchQueue(label: "orchardpane.interop.\(label)")
}

private func awaitReady(connection: NWConnection, queue: DispatchQueue, timeout: TimeInterval) async throws {
    let waiter = Waiter()
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
        waiter.arm(continuation)
        queue.asyncAfter(deadline: .now() + timeout) {
            _ = waiter.resume(.failure(PairingV2SessionError.timedOut))
        }
        connection.stateUpdateHandler = { state in
            switch state {
            case .ready:
                _ = waiter.resume(.success(()))
            case .failed(let error):
                _ = waiter.resume(.failure(error))
            case .cancelled:
                _ = waiter.resume(.failure(PairingV2SessionError.connectionClosed))
            default:
                break
            }
        }
        connection.start(queue: queue)
    }
}

private func awaitListening(listener: NWListener, queue: DispatchQueue, timeout: TimeInterval) async throws {
    let waiter = Waiter()
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
        waiter.arm(continuation)
        queue.asyncAfter(deadline: .now() + timeout) {
            _ = waiter.resume(.failure(PairingV2SessionError.timedOut))
        }
        listener.stateUpdateHandler = { state in
            switch state {
            case .ready:
                _ = waiter.resume(.success(()))
            case .failed(let error):
                _ = waiter.resume(.failure(error))
            case .cancelled:
                _ = waiter.resume(.failure(PairingV2SessionError.connectionClosed))
            default:
                break
            }
        }
        listener.start(queue: queue)
    }
}

/// Holds the accepted connection between the listener callback and the waiter.
private final class AcceptedConnection: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: NWConnection?

    var connection: NWConnection? {
        get {
            lock.lock()
            defer { lock.unlock() }
            return stored
        }
        set {
            lock.lock()
            stored = newValue
            lock.unlock()
        }
    }
}

private func acceptOne(listener: NWListener, queue: DispatchQueue,
                       timeout: TimeInterval) async throws -> NWConnection {
    let box = AcceptedConnection()
    let waiter = Waiter()
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
        waiter.arm(continuation)
        queue.asyncAfter(deadline: .now() + timeout) {
            _ = waiter.resume(.failure(PairingV2SessionError.timedOut))
        }
        listener.newConnectionHandler = { connection in
            box.connection = connection
            _ = waiter.resume(.success(()))
        }
    }
    guard let connection = box.connection else { throw PairingV2SessionError.connectionClosed }
    return connection
}

private func errorKind(_ error: Error) -> String {
    if let session = error as? PairingV2SessionError {
        switch session {
        case .timedOut: return "timeout"
        case .connectionClosed: return "io"
        case .legacyPairingRequired: return "legacy_rejected"
        case .abort(let reason):
            switch reason {
            case .confirmMismatch: return "confirm_mismatch"
            case .pinExpired: return "pin_expired"
            case .tooManyAttempts: return "too_many_attempts"
            case .legacyRejected: return "legacy_rejected"
            case .unsupportedVersion: return "unsupported_version"
            case .malformed, .unexpectedProtocol: return "malformed"
            }
        case .protocolViolation: return "malformed"
        case .pin(.expired): return "pin_expired"
        case .pin(.consumed): return "pin_expired"
        case .pin(.tooManyAttempts): return "too_many_attempts"
        case .pin(.invalidPin): return "invalid_pin"
        }
    }
    if let v2 = error as? PairingV2Error {
        switch v2 {
        case .confirmMismatch: return "confirm_mismatch"
        case .pinPolicy: return "pin_expired"
        case .incompatible: return "legacy_rejected"
        case .invalidArgument: return "invalid_pin"
        case .malformedFrame: return "malformed"
        default: return "internal"
        }
    }
    if let frame = error as? PairingV2FrameError {
        switch frame {
        case .abort(let reason, _):
            return reason == .confirmMismatch ? "confirm_mismatch" : "malformed"
        default:
            return "malformed"
        }
    }
    return "internal"
}

// MARK: - Identity

private func debugStep(_ step: String) {
    FileHandle.standardError.write(Data("[step] \(step)\n".utf8))
}

private func pem(_ der: Data, label: String) -> String {
    let encoded = der.base64EncodedString(options: [.lineLength64Characters, .endLineWithLineFeed])
    return "-----BEGIN \(label)-----\n\(encoded)\n-----END \(label)-----\n"
}

private struct HostTLSIdentity {
    let identity: SecIdentity
    let fingerprint: Data
}

/// Loads the Rust `HostIdentity` files (`host.cert.der`, `private-key.der`) into a
/// `SecIdentity` through a temporary PKCS#12. Localhost harness only.
private func loadIdentity(keyFile: String) throws -> HostTLSIdentity {
    let directory = URL(fileURLWithPath: keyFile + ".identity", isDirectory: true)
    let certPath = directory.appendingPathComponent("host.cert.der")
    let keyPath = directory.appendingPathComponent("private-key.der")
    let certDER = try Data(contentsOf: certPath)
    debugStep("read cert")
    let keyDER = try Data(contentsOf: keyPath)

    let scratch = URL(fileURLWithPath: NSTemporaryDirectory())
        .appendingPathComponent("orchardpane-interop-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: scratch) }
    let certPEM = scratch.appendingPathComponent("cert.pem")
    let keyPEM = scratch.appendingPathComponent("key.pem")
    let passwordFile = scratch.appendingPathComponent("password")
    let archive = scratch.appendingPathComponent("identity.p12")
    try Data(pem(certDER, label: "CERTIFICATE").utf8).write(to: certPEM)
    debugStep("wrote cert pem")
    try Data(pem(keyDER, label: "PRIVATE KEY").utf8).write(to: keyPEM)
    var passwordBytes = [UInt8](repeating: 0, count: 24)
    guard SecRandomCopyBytes(kSecRandomDefault, passwordBytes.count, &passwordBytes) == errSecSuccess else {
        throw PairingV2SessionError.protocolViolation("no identity password")
    }
    let password = Data(passwordBytes).base64EncodedString()
    try Data(password.utf8).write(to: passwordFile)

    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/openssl")
    process.arguments = ["pkcs12", "-export", "-in", certPEM.path, "-inkey", keyPEM.path,
                         "-out", archive.path, "-passout", "file:" + passwordFile.path]
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    do { try process.run() } catch { debugStep("process.run threw \(error)"); throw error }
    debugStep("openssl ran")
    process.waitUntilExit()
    guard process.terminationStatus == 0 else {
        throw PairingV2SessionError.protocolViolation("pkcs12 export failed")
    }
    var items: CFArray?
    var options: [String: Any] = [kSecImportExportPassphrase as String: password]
    if #available(macOS 15, *) { options[kSecImportToMemoryOnly as String] = true }
    let status = SecPKCS12Import(try Data(contentsOf: archive) as CFData, options as CFDictionary, &items)
    guard status == errSecSuccess, let first = (items as? [[String: Any]])?.first,
          let reference = first[kSecImportItemIdentity as String] else {
        throw PairingV2SessionError.protocolViolation("identity import failed (\(status))")
    }
    guard CFGetTypeID(reference as CFTypeRef) == SecIdentityGetTypeID() else {
        throw PairingV2SessionError.protocolViolation("imported identity has the wrong type")
    }
    let identity = unsafeDowncast(reference as AnyObject, to: SecIdentity.self)
    return HostTLSIdentity(identity: identity,
                           fingerprint: Data(SHA256.hash(data: certDER)))
}

// MARK: - Roles

private func runClient(_ options: [String: String], printToken: Bool) async throws {
    guard let host = options["--host"], let portText = options["--port"],
          let pin = options["--pin"], let clientId = options["--client-id"],
          let port = NWEndpoint.Port(portText) else {
        throw PairingV2SessionError.protocolViolation("missing client arguments")
    }
    let binding = TLSParameters.CertificateBinding()
    let parameters = TLSParameters.pairingPIN(binding: binding)
    let queue = makeQueue("client")
    let connection = NWConnection(host: NWEndpoint.Host(host), port: port, using: parameters)
    defer { connection.cancel() }
    try await awaitReady(connection: connection, queue: queue, timeout: 15)
    guard let fingerprint = binding.fingerprint else {
        throw PairingV2SessionError.protocolViolation("no certificate binding")
    }
    let stream = NWConnectionPairingStream(connection: connection, queue: queue, timeout: 15)
    let token = try await PairingV2ClientHandshake.run(
        stream: stream, pin: pin, clientId: clientId, binding: fingerprint)
    let tokenField = printToken ? ",\"token_hex\":\"\(hex(token.copyBytes()))\"" : ""
    emit("{\"event\":\"result\",\"ok\":true,\"protocol\":\"v2\",\"fingerprint_hex\":\"\(hex(fingerprint))\"\(tokenField)}")
}

private func runHost(_ options: [String: String], printToken: Bool) async throws {
    guard let pin = options["--pin"], let keyFile = options["--key-file"],
          let clientsFile = options["--clients-file"] else {
        throw PairingV2SessionError.protocolViolation("missing host arguments")
    }
    let portText = options["--port"] ?? "0"
    guard let requestedPort = UInt16(portText) else {
        throw PairingV2SessionError.protocolViolation("bad --port")
    }
    let tls = try loadIdentity(keyFile: keyFile)
    debugStep("identity loaded")
    var credentials = PairingV2HostCredentials(
        pin: try PairingPinTracker(pin: pin),
        tokens: loadTokens(clientsFile: clientsFile))
    let queue = makeQueue("host")
    let parameters = TLSParameters.server(identity: tls.identity)
    debugStep("server parameters built")
    let listener: NWListener
    do { listener = try NWListener(using: parameters, on: NWEndpoint.Port(rawValue: requestedPort) ?? .any) } catch { debugStep("NWListener threw \(error)"); throw error }
    debugStep("listener created")
    defer { listener.cancel() }
    try await awaitListening(listener: listener, queue: queue, timeout: 10)
    let port = listener.port?.rawValue ?? requestedPort
    emit("{\"event\":\"listening\",\"port\":\(port),\"fingerprint_hex\":\"\(hex(tls.fingerprint))\"}")

    let connection = try await acceptOne(listener: listener, queue: queue, timeout: 30)
    defer { connection.cancel() }
    try await awaitReady(connection: connection, queue: queue, timeout: 15)
    let stream = NWConnectionPairingStream(connection: connection, queue: queue, timeout: 15)
    let session = try await PairingV2ServerHandshake.accept(
        stream: stream, credentials: &credentials, binding: tls.fingerprint)
    if let clientId = session.clientId {
        credentials.tokens[clientId] = session.token
        saveTokens(clientsFile: clientsFile, tokens: credentials.tokens)
    }
    let clientField = session.clientId.map { ",\"client_id\":\(jsonString($0))" } ?? ",\"client_id\":null"
    let tokenField = printToken ? ",\"token_hex\":\"\(hex(session.token.copyBytes()))\"" : ""
    emit("{\"event\":\"result\",\"ok\":true,\"protocol\":\"\(session.protocolVersion.rawValue)\"\(clientField)\(tokenField)}")
}

private func loadTokens(clientsFile: String) -> [String: PairingToken] {
    guard let text = try? String(contentsOfFile: clientsFile, encoding: .utf8) else { return [:] }
    var tokens: [String: PairingToken] = [:]
    for line in text.split(separator: "\n") {
        let parts = line.split(separator: "\t", maxSplits: 1)
        guard parts.count == 2, parts[1].count == 64 else { continue }
        var bytes = [UInt8]()
        var index = parts[1].startIndex
        while index < parts[1].endIndex {
            let next = parts[1].index(index, offsetBy: 2)
            guard let byte = UInt8(parts[1][index..<next], radix: 16) else { break }
            bytes.append(byte)
            index = next
        }
        if let token = try? PairingToken(bytes: Data(bytes)) {
            tokens[String(parts[0])] = token
        }
    }
    return tokens
}

private func saveTokens(clientsFile: String, tokens: [String: PairingToken]) {
    let text = tokens.map { "\($0.key)\t\(hex($0.value.copyBytes()))\n" }.joined()
    try? Data(text.utf8).write(to: URL(fileURLWithPath: clientsFile))
}

// MARK: - Entry point

private func parse(_ arguments: [String]) -> (String, [String: String], [String]) {
    guard let role = arguments.first else { return ("", [:], []) }
    var options: [String: String] = [:]
    var flags: [String] = []
    var index = 1
    while index < arguments.count {
        let argument = arguments[index]
        if argument.hasPrefix("--") {
            if index + 1 < arguments.count, !arguments[index + 1].hasPrefix("--") {
                options[argument] = arguments[index + 1]
                index += 2
                continue
            }
            flags.append(argument)
        }
        index += 1
    }
    return (role, options, flags)
}

let parsed = parse(Array(CommandLine.arguments.dropFirst()))
let printToken = parsed.2.contains("--print-token")
switch parsed.0 {
case "host":
    do {
        try await runHost(parsed.1, printToken: printToken)
        exit(0)
    } catch {
        emit("{\"event\":\"result\",\"ok\":false,\"error\":\"\(errorKind(error))\"}")
        FileHandle.standardError.write(Data("pairing-interop host: \(error)\n".utf8))
        exit(1)
    }
case "client":
    do {
        try await runClient(parsed.1, printToken: printToken)
        exit(0)
    } catch {
        emit("{\"event\":\"result\",\"ok\":false,\"error\":\"\(errorKind(error))\"}")
        FileHandle.standardError.write(Data("pairing-interop client: \(error)\n".utf8))
        exit(1)
    }
default:
    FileHandle.standardError.write(Data(
        "usage: pairing-interop <host|client> [options]\n".utf8))
    exit(2)
}
