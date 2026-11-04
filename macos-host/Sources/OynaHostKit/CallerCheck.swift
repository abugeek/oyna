import Foundation
import Security

/// Who may talk to the privileged daemon (plan 02 M2, plan 13 rule 6).
///
/// Two layers:
///
/// 1. `NSXPCConnection.setCodeSigningRequirement(_:)` (macOS 13+) makes the
///    system check **every message** against `requirement` using the peer's
///    audit token; a process that does not match is disconnected. This is the
///    real boundary and needs no token handling here.
/// 2. `isAllowed(processIdentifier:)` runs once when the connection arrives, so
///    the daemon can log the peer's signing identifier and refuse early.
///
/// `identifier` alone is not a boundary (anyone can sign a binary with that
/// identifier), so the default also requires an Apple-issued anchor: a
/// self-signed or ad-hoc app is refused. A release build can pin the team by
/// appending `and certificate leaf[subject.OU] = "<TEAMID>"`.
public enum CallerCheck {
    /// The designated requirement the daemon enforces.
    public static let requirement = #"identifier "oyna.abugeek.macos" and anchor apple generic"#

    /// Whether the process with this pid satisfies `requirement`.
    public static func isAllowed(processIdentifier: pid_t, requirement text: String = requirement) -> Bool {
        guard let code = code(for: processIdentifier),
              let requirement = requirement(text)
        else {
            return false
        }
        return SecCodeCheckValidity(code, [], requirement) == errSecSuccess
    }

    /// The peer's signing identifier, for the daemon log. `nil` when unsigned.
    public static func signingIdentifier(processIdentifier: pid_t) -> String? {
        guard let code = code(for: processIdentifier) else { return nil }
        var staticCode: SecStaticCode?
        guard SecCodeCopyStaticCode(code, [], &staticCode) == errSecSuccess,
              let staticCode
        else {
            return nil
        }
        var information: CFDictionary?
        guard SecCodeCopySigningInformation(staticCode, [], &information) == errSecSuccess,
              let information = information as? [String: Any]
        else {
            return nil
        }
        return information[kSecCodeInfoIdentifier as String] as? String
    }

    /// Compiles a requirement string; `nil` when it is malformed.
    public static func requirement(_ text: String) -> SecRequirement? {
        var requirement: SecRequirement?
        guard SecRequirementCreateWithString(text as CFString, [], &requirement) == errSecSuccess else {
            return nil
        }
        return requirement
    }

    private static func code(for processIdentifier: pid_t) -> SecCode? {
        let attributes = [kSecGuestAttributePid: NSNumber(value: processIdentifier)] as CFDictionary
        var code: SecCode?
        guard SecCodeCopyGuestWithAttributes(nil, attributes, [], &code) == errSecSuccess else {
            return nil
        }
        return code
    }
}
