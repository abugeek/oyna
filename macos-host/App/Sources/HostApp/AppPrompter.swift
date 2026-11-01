import AppKit
import Foundation
import OynaHostKit
import OynaStreamCore

/// Answers the host's two questions with real windows instead of the CLI's
/// `readLine` and `osascript` dialog.
///
/// The session thread blocks until the person answers, exactly as the CLI
/// prompter does, so the timeouts and the refusal paths are the same code that
/// A2 tested; only the surface changed. Every call hops to the main thread
/// because it creates windows, and returns on the caller's thread.
public final class AppPrompter: HostPrompter {
    /// One prompter per process: the engine reads it when it starts, and a
    /// second instance would only mean two windows for one question.
    public static let shared = AppPrompter()

    private let pairingTimeout: TimeInterval
    private let consentTimeout: TimeInterval
    private let autoAcceptPairing: Bool

    /// Called on the main thread when a question is about to be asked, so the
    /// app can raise itself in front of whatever is on screen.
    public var willPrompt: (() -> Void)?

    public init(pairingTimeout: TimeInterval = 120,
                consentTimeout: TimeInterval = 25,
                autoAcceptPairing: Bool = false) {
        self.pairingTimeout = pairingTimeout
        self.consentTimeout = consentTimeout
        self.autoAcceptPairing = autoAcceptPairing
    }

    public func pairRequest(_ confirmation: CoreConfirmation, peer: String) -> CorePairingChoice {
        if autoAcceptPairing {
            log("auto-accepting pairing from \(peer)")
            return .accept
        }
        let answer: Bool? = ask(timeout: pairingTimeout) { (respond: @escaping (Bool) -> Void) in
            self.willPrompt?()
            let alert = NSAlert()
            alert.messageText = "Pair with \(peer)?"
            // Plan 15 AX4: the code and emblem have to be comparable by ear, so
            // the body repeats them as spoken words underneath the visual ones.
            alert.informativeText = """
                Compare these with the other device. If they are the same, \
                it is safe to pair.

                Code  \(confirmation.groupedDigits)
                Emblem  \(confirmation.emblemGlyphs)

                \(EmblemSpeech.sentence(for: confirmation))
                """
            alert.addButton(withTitle: "Pair")
            alert.addButton(withTitle: "Don't Pair")
            alert.alertStyle = .informational
            respond(alert.runModal() == .alertFirstButtonReturn)
        }
        return answer == true ? .accept : .reject
    }

    public func viewerRequest(peer: String) -> ViewerDecision {
        let answer: ViewerDecision? = ask(timeout: consentTimeout) { respond in
            self.willPrompt?()
            let alert = NSAlert()
            alert.messageText = "\(peer) wants to view this screen"
            alert.informativeText = "You can allow control, allow watching only, or refuse."
            alert.addButton(withTitle: "Allow Control")
            alert.addButton(withTitle: "Watch Only")
            alert.addButton(withTitle: "Refuse")
            alert.alertStyle = .informational
            switch alert.runModal() {
            case .alertFirstButtonReturn: respond(.control)
            case .alertSecondButtonReturn: respond(.watchOnly)
            default: respond(.refuse)
            }
        }
        guard let decision = answer else {
            log("consent prompt timed out; refusing viewer")
            return .refuse
        }
        return decision
    }

    /// Runs `show` on the main thread and waits for `respond` up to `timeout`.
    /// A timeout returns nil so each caller applies the same refusal the CLI
    /// applies when nobody answers.
    private func ask<T>(timeout: TimeInterval, _ show: @escaping (@escaping (T) -> Void) -> Void) -> T? {
        let semaphore = DispatchSemaphore(value: 0)
        let box = AnswerBox<T>()
        DispatchQueue.main.async {
            NSApp.activate(ignoringOtherApps: true)
            show { value in
                box.set(value)
                semaphore.signal()
            }
        }
        guard semaphore.wait(timeout: .now() + timeout) == .success else { return nil }
        return box.value
    }
}

/// One answer written by the main thread and read by the session thread after
/// the semaphore, so the value is published before it is read.
private final class AnswerBox<T> {
    private let lock = NSLock()
    private var stored: T?

    func set(_ value: T) {
        lock.lock()
        stored = value
        lock.unlock()
    }

    var value: T? {
        lock.lock()
        defer { lock.unlock() }
        return stored
    }
}

/// Adapts the kit's two callbacks to the engine's viewer list.
final class ViewerTracker: HostEvents {
    private let lock = NSLock()
    private var sessions: [ViewerSession] = []
    var onChange: (([ViewerSession]) -> Void)?

    var current: [ViewerSession] {
        lock.lock()
        defer { lock.unlock() }
        return sessions
    }

    func sessionStarted(peer: String, canControl: Bool) {
        lock.lock()
        sessions.removeAll { $0.peer == peer }
        sessions.append(ViewerSession(peer: peer, canControl: canControl))
        let snapshot = sessions
        lock.unlock()
        onChange?(snapshot)
    }

    func sessionEnded(peer: String) {
        lock.lock()
        sessions.removeAll { $0.peer == peer }
        let snapshot = sessions
        lock.unlock()
        onChange?(snapshot)
    }
}
