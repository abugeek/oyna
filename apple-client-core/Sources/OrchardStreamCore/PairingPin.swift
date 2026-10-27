import Foundation
import Security

/// PIN lifetime and attempt limit, matching `PinPolicy` in the Rust core and the
/// table in section 2.6 of `docs/design/pairing-v2.md`.
public struct PairingPinPolicy: Sendable, Equatable {
    public let lifetime: TimeInterval
    public let maxAttempts: UInt8

    public init(lifetime: TimeInterval, maxAttempts: UInt8) {
        self.lifetime = lifetime
        self.maxAttempts = maxAttempts
    }

    /// 120 seconds, five attempts.
    public static let standard = PairingPinPolicy(lifetime: 120, maxAttempts: 5)
}

/// Why a PIN cannot be used for another attempt.
public enum PairingPinError: Error, Equatable, Sendable, CustomStringConvertible {
    case expired
    case consumed
    case tooManyAttempts
    case invalidPin

    public var description: String {
        switch self {
        case .expired: return "the pairing PIN expired"
        case .consumed: return "the pairing PIN was already used"
        case .tooManyAttempts: return "too many pairing attempts; a new PIN was generated"
        case .invalidPin: return "a pairing PIN is exactly 6 digits"
        }
    }
}

/// What the host UI should show for the current PIN. Never carries the PIN text.
public enum PairingPinState: Equatable, Sendable {
    case active(remaining: UInt8, expiresIn: TimeInterval)
    case expired
    case consumed
}

/// The host's single-use, expiring, attempt-limited PIN.
///
/// Owned by one queue (the paired listener) and mutated through `mutating`
/// methods, so it needs no lock. It mirrors `PinTracker` in the Rust core; the
/// PAKE itself is still driven by the C ABI.
public struct PairingPinTracker: Sendable {
    public private(set) var pin: String
    public let policy: PairingPinPolicy
    public private(set) var issuedAt: Date
    public private(set) var regenerations: Int
    private var used: Bool
    private var failures: UInt8

    /// - Parameter now: the issue time; injected so tests can expire a PIN.
    public init(pin: String, policy: PairingPinPolicy = .standard, now: Date = Date()) throws {
        guard pairingPinIsValid(pin) else { throw PairingPinError.invalidPin }
        self.pin = pin
        self.policy = policy
        self.issuedAt = now
        self.regenerations = 0
        self.used = false
        self.failures = 0
    }

    /// A uniformly random PIN. Rejection sampling, not modulo: 4_294_000_000 is
    /// the largest multiple of 1_000_000 below `UInt32.max + 1`.
    public static func random(policy: PairingPinPolicy = .standard, now: Date = Date()) -> PairingPinTracker {
        var pin = "000000"
        for _ in 0..<8 {
            var value: UInt32 = 0
            guard SecRandomCopyBytes(kSecRandomDefault, MemoryLayout<UInt32>.size, &value) == errSecSuccess else {
                continue
            }
            guard value < 4_294_000_000 else { continue }
            pin = String(format: "%06u", value % 1_000_000)
            break
        }
        // `pin` is always 6 digits, so this cannot fail; keep the fallback honest
        // rather than force-unwrapping if the platform random source is broken.
        return (try? PairingPinTracker(pin: pin, policy: policy, now: now))
            ?? PairingPinTracker(uncheckedPin: pin, policy: policy, now: now)
    }

    private init(uncheckedPin: String, policy: PairingPinPolicy, now: Date) {
        pin = uncheckedPin
        self.policy = policy
        issuedAt = now
        regenerations = 0
        used = false
        failures = 0
    }

    public var attemptsRemaining: UInt8 { used ? 0 : policy.maxAttempts - failures }

    public func state(now: Date = Date()) -> PairingPinState {
        if used { return .consumed }
        let age = now.timeIntervalSince(issuedAt)
        if age >= policy.lifetime { return .expired }
        return .active(remaining: attemptsRemaining, expiresIn: policy.lifetime - age)
    }

    /// Called before the PAKE so an expired or consumed PIN is rejected early.
    public func beginAttempt(now: Date = Date()) throws {
        switch state(now: now) {
        case .consumed: throw PairingPinError.consumed
        case .expired: throw PairingPinError.expired
        case .active: return
        }
    }

    /// A successful pairing consumes the PIN; it stays consumed until the host
    /// explicitly regenerates it.
    public mutating func recordSuccess() {
        used = true
    }

    /// Counts a failure. On the last allowed attempt the PIN is replaced and
    /// `tooManyAttempts` is returned, so the caller logs the peer and never the PIN.
    public mutating func recordFailure(now: Date = Date()) throws {
        failures = failures &+ 1
        if failures >= policy.maxAttempts {
            regenerate(now: now)
            throw PairingPinError.tooManyAttempts
        }
    }

    /// Replaces the PIN (a new random one unless `pin` is given) and resets the
    /// attempt counter.
    public mutating func regenerate(pin: String? = nil, now: Date = Date()) {
        if let pin, pairingPinIsValid(pin) {
            self.pin = pin
        } else {
            self.pin = PairingPinTracker.random(policy: policy, now: now).pin
        }
        issuedAt = now
        used = false
        failures = 0
        regenerations &+= 1
    }
}
