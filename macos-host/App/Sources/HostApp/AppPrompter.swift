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
///
/// Two rules keep a security prompt honest, and both were learned from the A5
/// rig check:
///
/// 1. **One question at a time.** A second request waits for the first to
///    finish. Two stacked alerts let a person read the digits from one and
///    press the button on the other.
/// 2. **A timeout closes its window.** `runModal` keeps running when the
///    session side gives up, so the alert used to stay on screen and the *next*
///    pairing attempt showed the *previous* code — the Mac displayed `983 718`
///    while the phone displayed `222 505` for the same exchange. On timeout the
///    window is closed and the modal session aborted, so the next prompt is
///    built from the new confirmation.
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

    /// Called on the main thread after a pairing comparison is answered. The
    /// app closes its "Ready to pair" window here: the offer has been used, so
    /// leaving the countdown on screen says an offer is still open when it is
    /// not (seen on the rig, 2026-11-01).
    public var didAnswerPairing: ((Bool) -> Void)?

    /// Serialises questions. Held by the asking thread for the whole wait, so a
    /// second pairing request blocks rather than stacking a second alert.
    private let promptOrder = NSLock()

    /// The alert on screen, and which request it belongs to. Main thread only.
    private var activeAlert: PromptSurface?
    private var activeGeneration = 0
    private var nextGeneration = 0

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
            return .acceptSaved
        }
        let dir = HostIdentity.defaultDeviceDirectory()
        let myCount = TrustedDeviceStore.myDevicesCount(at: dir)
        let softCap = TrustedDeviceStore.myDevicesSoftCap(at: dir)
        let choice = ask(timeout: pairingTimeout) {
            self.willPrompt?()
            return self.pairingAlert(confirmation, peer: peer, myDevicesCount: myCount, softCap: softCap)
        } ?? .reject
        let accepted: Bool
        switch choice {
        case .acceptSaved, .acceptMine, .acceptOnce: accepted = true
        default: accepted = false
        }
        // The answer arrives on the session thread. The app closes its "Ready
        // to pair" window here, and AppKit windows may only be touched on the
        // main thread — doing it inline crashed the host with EXC_BREAKPOINT
        // ("Must only be used from the main thread") right after a comparison
        // was accepted from the iOS viewer on 2026-11-02.
        reportPairingAnswer(accepted)
        if case .acceptOnce = choice { log("pairing with \(peer) accepted just this once") }
        return choice
    }

    /// Asks whether a one-off visitor should be remembered as a Saved device.
    public func rememberRequest(peer: String) -> Bool {
        let save = ask(timeout: consentTimeout) {
            self.willPrompt?()
            return self.rememberAlert(peer: peer)
        } ?? false
        log(save ? "visitor \(peer) saved as a Saved device" : "visitor \(peer) kept for this visit only")
        return save
    }

    /// Hands the pairing answer to the app on the main thread.
    internal func reportPairingAnswer(_ accepted: Bool) {
        guard let didAnswerPairing else { return }
        DispatchQueue.main.async { didAnswerPairing(accepted) }
    }

    public func viewerRequest(peer: String) -> ViewerDecision {
        let decision = ask(timeout: consentTimeout) { self.willPrompt?(); return self.consentAlert(peer: peer) }
        guard let decision else {
            log("consent prompt timed out; refusing viewer")
            return .refuse
        }
        return decision
    }

    /// One file in the visitor transfer prompt (plan 13 rule 7).
    public struct FilePromptItem: Sendable {
        public let name: String
        public let size: UInt64
        /// The warning line for a risky type, already carrying the plan's
        /// "This file can run code" wording; `nil` for an ordinary file.
        public let warning: String?

        public init(name: String, size: UInt64, warning: String?) {
            self.name = name
            self.size = size
            self.warning = warning
        }
    }

    /// Asks whether a one-off visitor may send these files.
    ///
    /// The list is the point: the person must see every name and size, with
    /// risky types in the warning colour, before anything is written.
    public func filesRequest(peer: String, items: [FilePromptItem]) -> Bool {
        let allowed = ask(timeout: consentTimeout) {
            self.willPrompt?()
            return self.filesAlert(peer: peer, items: items)
        } ?? false
        log(allowed
            ? "file transfer from \(peer) allowed (\(items.count) files)"
            : "file transfer from \(peer) refused or timed out")
        return allowed
    }

    private func filesAlert(peer: String,
                            items: [FilePromptItem]) -> (PromptSurface, (NSApplication.ModalResponse) -> Bool) {
        let alert = NSAlert()
        let count = items.count
        alert.messageText = count == 1
            ? LF("files.request_title_one", "%@ wants to send a file", peer)
            : LF("files.request_title_many", "%@ wants to send %d files", peer, count)
        alert.informativeText = L(
            "files.request_message",
            "Files are saved to your Downloads folder, quarantined by macOS, and never opened automatically.")
        alert.addButton(withTitle: L("files.receive", "Receive"))
        alert.addButton(withTitle: L("files.cancel", "Cancel"))
        alert.alertStyle = .warning

        let body: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 12),
            .foregroundColor: NSColor.labelColor,
        ]
        let warning: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 12, weight: .semibold),
            .foregroundColor: NSColor.systemOrange,
        ]
        let text = NSMutableAttributedString()
        for item in items.prefix(16) {
            text.append(NSAttributedString(
                string: "\(item.name)  —  \(Self.byteCount(item.size))\n",
                attributes: body))
            if let line = item.warning {
                text.append(NSAttributedString(string: "    \(line)\n", attributes: warning))
            }
        }
        if count > 16 {
            text.append(NSAttributedString(
                string: LF("files.list_more", "… and %d more", count - 16) + "\n", attributes: body))
        }

        let view = NSTextView(frame: NSRect(x: 0, y: 0, width: 420, height: 170))
        view.isEditable = false
        view.isSelectable = false
        view.drawsBackground = false
        view.textStorage?.setAttributedString(text)
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 420, height: 170))
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false
        scroll.documentView = view
        alert.accessoryView = scroll

        return (alert, { $0 == .alertFirstButtonReturn })
    }

    private static func byteCount(_ bytes: UInt64) -> String {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        return formatter.string(fromByteCount: Int64(clamping: bytes))
    }

    // MARK: - The two dialogs

    /// The host's half of F2: the same code and emblems the other screen shows.
    private func pairingAlert(_ confirmation: CoreConfirmation,
                              peer: String,
                              myDevicesCount: Int,
                              softCap: Int) -> (PromptSurface, (NSApplication.ModalResponse) -> CorePairingChoice) {
        let panel = PromptPanel(title: LF("pairing.title", "Add %@?", peer)) { finish in
            HostPairingPrompt(peer: peer,
                              digits: confirmation.groupedDigits,
                              shapes: confirmation.shapes,
                              colors: confirmation.colors,
                              spoken: EmblemSpeech.sentence(for: confirmation),
                              myDevicesCount: myDevicesCount,
                              softCap: softCap,
                              finish: finish)
        }
        return (panel, { response in
            switch response {
            case PairingModalCode.save: return .acceptSaved
            case PairingModalCode.mine: return .acceptMine
            case PairingModalCode.once: return .acceptOnce
            default: return .reject
            }
        })
    }

    private func rememberAlert(peer: String) -> (PromptSurface, (NSApplication.ModalResponse) -> Bool) {
        let panel = PromptPanel(title: LF("visitor.save_title", "Save %@?", peer)) { finish in
            RememberVisitorPrompt(peer: peer, finish: finish)
        }
        return (panel, { $0 == .alertFirstButtonReturn })
    }

    /// F5: a full sheet, never a toast. Viewing is the primary answer; control
    /// is a separate choice that only appears after ten seconds.
    private func consentAlert(peer: String) -> (PromptSurface, (NSApplication.ModalResponse) -> ViewerDecision) {
        let panel = PromptPanel(title: LF("consent.view_request_title", "%@ wants to see your screen", peer)) { finish in
            ConsentPrompt(peer: peer, finish: finish)
        }
        return (panel, { response in
            switch response {
            case .alertFirstButtonReturn: return .watchOnly
            case .alertSecondButtonReturn: return .control
            default: return .refuse
            }
        })
    }

    // MARK: - Prompt lifecycle

    /// Runs one modal alert on the main thread and waits for it up to `timeout`.
    ///
    /// A timeout returns nil and *tears the window down*: the alert is closed
    /// and the modal session aborted, so nothing from this request can survive
    /// into the next one. A request that times out before its window has even
    /// been built is marked cancelled and never shown at all.
    private func ask<T>(timeout: TimeInterval,
                        _ make: @escaping () -> (PromptSurface, (NSApplication.ModalResponse) -> T)) -> T? {
        promptOrder.lock()
        defer { promptOrder.unlock() }

        let generation = nextGenerationLocked()
        let semaphore = DispatchSemaphore(value: 0)
        let box = AnswerBox<T>()
        let cancelled = CancelledPrompts()

        DispatchQueue.main.async { [weak self] in
            guard let self else { semaphore.signal(); return }
            guard !cancelled.contains(generation) else {
                // The session gave up while this block was queued. Showing the
                // window now is exactly the stale-prompt bug.
                semaphore.signal()
                return
            }
            NSApp.activate(ignoringOtherApps: true)
            let (alert, map) = make()
            self.activeAlert = alert
            self.activeGeneration = generation
            let response = alert.runPrompt()
            let wasCurrent = self.activeGeneration == generation
            if wasCurrent {
                self.activeAlert = nil
                self.activeGeneration = 0
            }
            // `.abort` means we closed it ourselves on timeout; the answer is
            // not the person's.
            if response != .abort, !cancelled.contains(generation) {
                box.set(map(response))
            }
            semaphore.signal()
        }

        guard semaphore.wait(timeout: .now() + timeout) == .success else {
            cancelled.insert(generation)
            log("prompt timed out after \(Int(timeout))s; closing it so the next one is fresh")
            DispatchQueue.main.async { [weak self] in
                guard let self, let alert = self.activeAlert,
                      self.activeGeneration == generation else { return }
                self.activeAlert = nil
                self.activeGeneration = 0
                alert.promptWindow.orderOut(nil)
                alert.promptWindow.close()
                NSApp.abortModal()
            }
            return nil
        }
        return box.value
    }

    private func nextGenerationLocked() -> Int {
        // Deliberately a monotonic counter rather than a Bool: a late callback
        // from an abandoned prompt must not be mistaken for the current one.
        let generation = generationCounter
        generationCounter += 1
        return generation
    }

    /// Guarded by `promptOrder`, so a plain `Int` is safe here.
    private var generationCounter = 1
}

/// Generations whose window must not be shown, or whose answer must be
/// ignored. Thread-safe because the asking thread sets it while the main
/// thread reads it.
private final class CancelledPrompts {
    private let lock = NSLock()
    private var values: Set<Int> = []

    func insert(_ generation: Int) {
        lock.lock()
        values.insert(generation)
        lock.unlock()
    }

    func contains(_ generation: Int) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return values.contains(generation)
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
