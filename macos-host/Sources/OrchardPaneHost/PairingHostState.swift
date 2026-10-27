import Foundation
import OrchardStreamCore

/// The host's pairing credentials, serialized behind one async mutex.
///
/// The PIN attempt counter and the token store have a single writer; running one
/// pairing handshake at a time is both the simplest correct policy and what the
/// PIN lifecycle in design 2.6 assumes. Tokens are persisted as
/// `client_id<TAB>hex` lines with `0600`, next to the pairing file.
final class PairingHostState: @unchecked Sendable {
    private let mutex = AsyncMutex()
    private var credentials: PairingV2HostCredentials
    private let storeURL: URL?

    init(credentials: PairingV2HostCredentials, storeURL: URL?) {
        self.credentials = credentials
        self.storeURL = storeURL
    }

    /// Runs one handshake and persists any newly enrolled client.
    func accept(stream: PairingV2ByteStream, binding: Data) async throws -> PairingV2Session {
        await mutex.lock()
        defer { mutex.unlock() }
        let session = try await PairingV2ServerHandshake.accept(
            stream: stream, credentials: &credentials, binding: binding)
        if session.clientId != nil {
            persist()
        }
        return session
    }

    /// A snapshot for tests and for the host's own status line; never printed.
    func snapshot() -> PairingV2HostCredentials {
        // Only called before `start` or from tests, so no lock is needed; guard
        // anyway with a best-effort read.
        credentials
    }

    private func persist() {
        guard let storeURL else { return }
        var text = ""
        for (clientId, token) in credentials.tokens where clientId != PairingHostState.legacyCodeKey {
            text += clientId + "\t" + token.copyBytes().map { String(format: "%02x", $0) }.joined() + "\n"
        }
        try? Data(text.utf8).write(to: storeURL, options: [.atomic])
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: storeURL.path)
    }

    /// Reserved key for the host's own pairing code (OPA1 legacy reconnects).
    static let legacyCodeKey = "host-pairing-code"

    /// Loads the enrolled tokens from `storeURL`, ignoring malformed lines.
    static func load(storeURL: URL?) -> [String: PairingToken] {
        guard let storeURL, let text = try? String(contentsOf: storeURL, encoding: .utf8) else {
            return [:]
        }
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
}
