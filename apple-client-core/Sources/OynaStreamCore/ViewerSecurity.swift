import Foundation
import Network

/// The transports an Oyna viewer may use to reach a host. There is
/// deliberately no plaintext case (plan 13 SEC1).
public enum ViewerTransport: Equatable, Sendable {
    /// Mutual TLS with this device's identity and the host's trust store.
    case deviceTLS
    /// TLS authenticated by the old long pairing code (`OPA1`/`OPA2`).
    case pinnedTLS
}

/// Why a viewer refuses to connect. Typed so the app can show a translated
/// string instead of matching error text.
public enum ViewerRefusal: Error, LocalizedError, Equatable, Sendable {
    /// The host offers neither a device session nor a long-code identity, so
    /// the only remaining transport would be the removed plaintext one.
    case hostTooOld

    /// The exact message every viewer shows for this refusal.
    public var message: String {
        switch self {
        case .hostTooOld:
            "This host is running an old, insecure version. Update it."
        }
    }

    public var errorDescription: String? { message }
}

/// The shared rule that keeps a viewer from ever selecting plaintext.
public enum ViewerSecurity {
    /// Returns the authenticated transport to use, or throws a
    /// ``ViewerRefusal`` before any TCP connection or hello is made.
    ///
    /// A long code wins over the `paired` flag: a host saved before the
    /// compatibility option was removed may carry `paired == false` plus a
    /// working code, and that pairing must keep working.
    public static func transport(paired: Bool, hasLegacyCode: Bool) throws -> ViewerTransport {
        if hasLegacyCode { return .pinnedTLS }
        if paired { return .deviceTLS }
        throw ViewerRefusal.hostTooOld
    }

    /// Whether a device-TLS failure is the shape a plaintext-only host
    /// produces. A TLS alert or a certificate problem is a trust decision and
    /// must stay an authentication/ pairing error; an invalid or corrupt
    /// record is what an OYN1 listener says when it receives a ClientHello.
    public static func failedForMissingTLS(_ error: Error) -> Bool {
        guard let core = error as? CoreDeviceError, case .tls(let detail) = core else {
            return false
        }
        let text = detail.lowercased()
        return !(text.contains("alert") || text.contains("certificate") || text.contains("unknown ca"))
    }
}

/// Remember one authenticated OPA1-only endpoint briefly. This selects the
/// first pinned exchange to try. It never authorizes a connection.
public actor PinnedLoginHint {
    private var last: (NWEndpoint, [UInt8], ContinuousClock.Instant)?

    public init() {}

    public func record(_ endpoint: NWEndpoint, fingerprint: [UInt8],
                       now: ContinuousClock.Instant = .now) {
        guard fingerprint.count == 32 else { return }
        last = (endpoint, fingerprint, now)
    }

    public func matches(_ endpoint: NWEndpoint, fingerprint: [UInt8],
                        now: ContinuousClock.Instant = .now) -> Bool {
        guard let (address, pin, observed) = last else { return false }
        return address == endpoint && pin == fingerprint && now >= observed &&
            now - observed < .seconds(60)
    }
}
