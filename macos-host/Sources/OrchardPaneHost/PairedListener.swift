import Foundation
import Network
import OrchardStreamCore
import Security

/// TLS terminates before any OPV1 bytes reach the existing session parser.
/// The plaintext backend listens only on an ephemeral loopback port.
///
/// Pairing runs inside TLS with `PairingV2ServerHandshake`: OPA2 for a PIN (CPace
/// bound to this host's certificate) and OPA1 for stored tokens, so an existing
/// paired client keeps reconnecting. The accepted token is handed to the backend
/// session in the loopback preamble so OPV2 can seal UDP with it.
final class PairedListener {
    private let listener: NWListener
    private let state: PairingHostState
    private let binding: Data
    private let backendPort: NWEndpoint.Port
    private let queue = DispatchQueue(label: "orchardpane.paired.listener")
    private var bridges: [UUID: PairedBridge] = [:]

    /// - Parameters:
    ///   - pin: the operator's fixed PIN, or nil when only stored pairings are
    ///     accepted. A nil PIN consumes the generated one immediately, so PIN
    ///     pairing cannot be used accidentally.
    ///   - allowLegacyPairing: accept the deterministic `SHA-256(pin)` OPA1
    ///     credential. On by default until every platform port ships (design 2.8).
    init(
        port: UInt16, backendPort: UInt16, keyFile: String? = nil, pin: String? = nil,
        allowLegacyPairing: Bool = true
    ) throws {
        guard let listenPort = NWEndpoint.Port(rawValue: port),
            let backend = NWEndpoint.Port(rawValue: backendPort)
        else { throw HostError.network("invalid TLS port") }
        let resolvedKeyFile = keyFile ?? "orchardpane.key"
        let pairing = try PairingIdentity(keyFile: resolvedKeyFile, pin: pin)
        let storeURL = URL(fileURLWithPath: resolvedKeyFile + ".clients")

        var tracker: PairingPinTracker
        if let pin {
            tracker = try PairingPinTracker(pin: pin)
        } else {
            tracker = PairingPinTracker.random()
            // No PIN was offered: consume it so the PIN path rejects attempts.
            tracker.recordSuccess()
        }
        var tokens = PairingHostState.load(storeURL: storeURL)
        // The host's own pairing code keeps authenticating OPA1 reconnects from
        // clients that were paired before v2.
        if let code = try? String(contentsOfFile: resolvedKeyFile, encoding: .utf8),
            let credential = PairingCode.parse(code), !credential.isPin,
            let legacy = try? PairingToken(bytes: credential.clientToken)
        {
            tokens[PairingHostState.legacyCodeKey] = legacy
        }
        let credentials = PairingV2HostCredentials(
            pin: tracker, tokens: tokens,
            allowsLegacyPinPairing: allowLegacyPairing)
        self.state = PairingHostState(credentials: credentials, storeURL: storeURL)
        self.binding = pairing.fingerprint
        self.backendPort = backend
        listener = try NWListener(using: TLSParameters.server(identity: pairing.identity), on: listenPort)
    }

    func start() {
        listener.newConnectionHandler = { [weak self] connection in
            guard let self, self.bridges.count < 8 else {
                connection.cancel()
                return
            }
            let id = UUID()
            let bridge = PairedBridge(
                client: connection, port: self.backendPort, state: self.state,
                binding: self.binding, queue: self.queue
            ) { [weak self] in
                self?.bridges.removeValue(forKey: id)
            }
            self.bridges[id] = bridge
            bridge.start()
        }
        listener.stateUpdateHandler = { state in
            if case .failed(let error) = state { log("paired listener failed: \(error)") }
            if case .ready = state { log("paired listener ready") }
        }
        listener.start(queue: queue)
    }
}
