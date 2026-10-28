import CryptoKit
import Foundation
import Network
import Security

public enum TLSParameters {
    /// Records the leaf certificate hash a PIN-mode TLS connection actually saw.
    ///
    /// The verify block runs on a Network.framework queue while the connection
    /// setup runs on the caller's; the lock is the hand-off. `@unchecked
    /// Sendable` is justified by that lock: the only shared state is a 32-byte
    /// value that is written once and then read.
    public final class CertificateBinding: @unchecked Sendable {
        private let lock = NSLock()
        private var value: Data?

        public init() {}

        /// SHA-256 of the server leaf certificate, once the handshake ran.
        public var fingerprint: Data? {
            lock.lock()
            defer { lock.unlock() }
            return value
        }

        func record(_ fingerprint: Data) {
            lock.lock()
            if value == nil { value = fingerprint }
            lock.unlock()
        }
    }

    /// PIN-mode TLS: accept any certificate (the PAKE authenticates the host) but
    /// record the leaf hash for the pairing v2 channel binding.
    public static func pairingPIN(binding: CertificateBinding) -> NWParameters {
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_set_verify_block(
            tls.securityProtocolOptions,
            { _, trust, complete in
                let trust = sec_trust_copy_ref(trust).takeRetainedValue()
                guard let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate],
                    let certificate = chain.first
                else {
                    complete(false)
                    return
                }
                let leaf = SecCertificateCopyData(certificate) as Data
                binding.record(Data(SHA256.hash(data: leaf)))
                complete(true)
            }, DispatchQueue(label: "orchardpane.tls.pin"))
        return parameters(tls)
    }

    public static func paired(key: Data, isPin: Bool = false) -> NWParameters {
        precondition(key.count == 64)
        let fingerprint = Data(key.prefix(32))
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_set_verify_block(
            tls.securityProtocolOptions,
            { _, trust, complete in
                if isPin {
                    // When pairing via PIN, TLS 1.3 provides the encrypted tunnel and
                    // authentication is enforced via the OPA1 token protocol.
                    complete(true)
                    return
                }
                let trust = sec_trust_copy_ref(trust).takeRetainedValue()
                guard let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let certificate = chain.first else {
                    complete(false)
                    return
                }
                let actual = Data(SHA256.hash(data: SecCertificateCopyData(certificate) as Data))
                // Explicit certificate pinning replaces public-PKI trust for this
                // private host. A different certificate is never accepted.
                complete(constantTimeEqual(actual, fingerprint))
            }, DispatchQueue(label: "orchardpane.tls.pin"))
        return parameters(tls)
    }

    public static func server(identity: SecIdentity) -> NWParameters {
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        guard let identity = sec_identity_create(identity) else { preconditionFailure("Missing TLS identity") }
        sec_protocol_options_set_local_identity(tls.securityProtocolOptions, identity)
        return parameters(tls)
    }

    public static func constantTimeEqual(_ lhs: Data, _ rhs: Data) -> Bool {
        guard lhs.count == rhs.count else { return false }
        return zip(lhs, rhs).reduce(UInt8(0)) { $0 | ($1.0 ^ $1.1) } == 0
    }

    private static func parameters(_ tls: NWProtocolTLS.Options) -> NWParameters {
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        return NWParameters(tls: tls, tcp: tcp)
    }
}
