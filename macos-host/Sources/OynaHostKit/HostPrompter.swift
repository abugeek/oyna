import Dispatch
import Foundation
import OynaStreamCore

/// What the person at this Mac chose for a viewer that is not trusted yet.
public enum ViewerDecision: Equatable {
    case control
    case watchOnly
    case refuse
}

/// The two questions the host asks the person at this Mac: comparing a pairing
/// code, and allowing a viewer to see the screen.
///
/// `CommandLinePrompter` answers them on the terminal, so the CLI behaves
/// exactly as it did before this seam existed. The menu-bar app (01-A3)
/// supplies its own implementation and shows windows instead; the answer is
/// returned from whatever thread the session runs on, and the session blocks
/// until it arrives.
public protocol HostPrompter: AnyObject {
    /// Asks whether to pair with `peer` after both sides computed `confirmation`.
    func pairRequest(_ confirmation: CoreConfirmation, peer: String) -> CorePairingChoice
    /// Asks whether an untrusted `peer` may view (and maybe control) the screen.
    func viewerRequest(peer: String) -> ViewerDecision
}

/// The CLI implementation: a `readLine` prompt for pairing and an `osascript`
/// dialog for viewer access. Both wait with a semaphore so a person who never
/// answers cannot hold a session queue forever.
public final class CommandLinePrompter: HostPrompter {
    private let autoAcceptPairing: Bool
    private let typedPairing: Bool
    private let autoAcceptOneOff: Bool
    private let pairingTimeout: TimeInterval
    private let consentTimeout: TimeInterval
    private let consentRunner: (String) -> String

    /// - Parameters:
    ///   - pairingTimeout: how long the terminal prompt waits for a line.
    ///   - consentTimeout: how long the consent dialog waits for an answer.
    ///   - consentRunner: runs the AppleScript and returns its output; tests
    ///     pass a closure so no real dialog is shown.
    public init(
        autoAcceptPairing: Bool = false,
        typedPairing: Bool = false,
        autoAcceptOneOff: Bool = false,
        pairingTimeout: TimeInterval = 120,
        consentTimeout: TimeInterval = 25,
        consentRunner: @escaping (String) -> String = CommandLinePrompter.runOsascript
    ) {
        self.autoAcceptPairing = autoAcceptPairing
        self.typedPairing = typedPairing
        self.autoAcceptOneOff = autoAcceptOneOff
        self.pairingTimeout = pairingTimeout
        self.consentTimeout = consentTimeout
        self.consentRunner = consentRunner
    }

    /// The CLI prompter for the flags the host was started with.
    public convenience init(options: HostOptions) {
        self.init(
            autoAcceptPairing: options.acceptPairing,
            typedPairing: options.pairTyped,
            autoAcceptOneOff: options.acceptOneOff
        )
    }

    public func pairRequest(_ confirmation: CoreConfirmation, peer: String) -> CorePairingChoice {
        if autoAcceptPairing {
            log("auto-accepting pairing from \(peer)")
            return typedPairing ? .showOnly : .acceptSaved
        }
        print("Pair with \(peer)? code \(confirmation.groupedDigits)  emblem \(confirmation.emblemGlyphs)")
        print("Allow? [s]ave / [m]y device / [o]nce / [N]o ", terminator: "")
        fflush(stdout)
        let semaphore = DispatchSemaphore(value: 0)
        var answer = ""
        DispatchQueue.global().async {
            if let line = readLine(strippingNewline: true) {
                answer = line.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            }
            semaphore.signal()
        }
        if semaphore.wait(timeout: .now() + pairingTimeout) == .success {
            if typedPairing && (answer.hasPrefix("y") || answer.hasPrefix("s") || answer.hasPrefix("m")) {
                return .showOnly
            }
            if answer.hasPrefix("m") { return .acceptMine }
            if answer.hasPrefix("o") { return .acceptOnce }
            if answer.hasPrefix("y") || answer.hasPrefix("s") { return .acceptSaved }
            return .reject
        }
        log("pairing prompt timed out")
        return .reject
    }

    public func viewerRequest(peer: String) -> ViewerDecision {
        if autoAcceptOneOff {
            log("auto-accepting one-off access from \(peer)")
            return .control
        }
        // Only characters an IP address can contain reach the AppleScript source.
        let safePeer = String(peer.filter { $0.isHexDigit || $0 == "." || $0 == ":" })
        let label = safePeer.isEmpty ? "A device" : safePeer
        let script = "display dialog \"\(label) wants to view this screen.\" "
            + "with title \"Oyna connection request\" "
            + "buttons {\"Refuse\", \"Watch only\", \"Allow control\"} "
            + "default button \"Refuse\" cancel button \"Refuse\" giving up after \(dialogSeconds)"
        let semaphore = DispatchSemaphore(value: 0)
        let runner = consentRunner
        var answer = ""
        DispatchQueue.global().async {
            answer = runner(script)
            semaphore.signal()
        }
        guard semaphore.wait(timeout: .now() + consentTimeout) == .success else {
            log("consent prompt timed out; refusing viewer")
            return .refuse
        }
        if answer.contains("gave up:true") { return .refuse }
        if answer.contains("button returned:Allow control") { return .control }
        if answer.contains("button returned:Watch only") { return .watchOnly }
        return .refuse
    }

    /// AppleScript's `giving up` takes whole seconds and must not be 0.
    private var dialogSeconds: Int {
        max(1, Int(consentTimeout.rounded(.up)))
    }

    /// Runs the consent AppleScript and returns its stdout. A launch failure
    /// reads as an empty answer, which `viewerRequest` refuses.
    public static func runOsascript(_ script: String) -> String {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        process.arguments = ["-e", script]
        let output = Pipe()
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            log("consent prompt unavailable (\(error)); refusing viewer")
            return ""
        }
        let data = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return String(data: data, encoding: .utf8) ?? ""
    }
}
