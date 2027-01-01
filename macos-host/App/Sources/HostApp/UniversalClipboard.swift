import AppKit
import IOKit
import OynaStreamCore

/// Serialize pasteboard access, session changes and the timer on the main thread.
@MainActor
final class UniversalClipboard: NSObject {
    static let shared = UniversalClipboard()
    var hosting: () -> Bool = { false }
    var viewing = false { didSet { refresh() } }
    private weak var receiver: DropReceiver?
    private var receiving = false
    private var suspended = Set<Notification.Name>()
    private var timer: Timer?
    private var seen: UInt64 = 0
    private var written: UInt64?
    private var changed: TimeInterval?
    private var token: UInt64 { UInt64(bitPattern: Int64(NSPasteboard.general.changeCount)) }

    private override init() {
        super.init()
        let workspace = NSWorkspace.shared.notificationCenter
        for (off, on) in [(NSWorkspace.willSleepNotification, NSWorkspace.didWakeNotification),
                          (NSWorkspace.screensDidSleepNotification, NSWorkspace.screensDidWakeNotification),
                          (NSWorkspace.sessionDidResignActiveNotification, NSWorkspace.sessionDidBecomeActiveNotification)] {
            observe(workspace, off, on)
        }
        observe(DistributedNotificationCenter.default(), .init("com.apple.screenIsLocked"),
                .init("com.apple.screenIsUnlocked"))
    }

    private func observe(_ center: NotificationCenter, _ off: Notification.Name, _ on: Notification.Name) {
        _ = center.addObserver(forName: off, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.suspended.insert(off)
                self?.refresh()
            }
        }
        _ = center.addObserver(forName: on, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.suspended.remove(off)
                self?.pause()
                self?.refresh()
            }
        }
    }

    private var unlocked: Bool {
        guard let state = CGSessionCopyCurrentDictionary() as? [String: Any],
              state[kCGSessionOnConsoleKey] as? Bool == true,
              state["CGSSessionScreenIsLocked"] as? Bool != true else { return false }
        // WindowServer can omit the lock flag. Require a positive console reading.
        let root = IORegistryGetRootEntry(kIOMainPortDefault)
        guard root != 0 else { return false }
        defer { IOObjectRelease(root) }
        return IORegistryEntryCreateCFProperty(root, "IOConsoleLocked" as CFString,
                                               kCFAllocatorDefault, 0)?.takeRetainedValue() as? Bool == false
    }

    func attach(_ next: DropReceiver?, _ receives: Bool) {
        if next == nil || receiver !== next {
            pause()
            receiver = next
            if let next { next.startClipboard(listener: Listener(next)) }
        }
        receiving = receives
        refresh()
    }

    private func pause() {
        guard let timer else { return }
        timer.invalidate()
        self.timer = nil
        changed = nil
        written = nil
        receiver?.setClipboardActive(active: false)
    }

    func refresh() {
        guard let receiver, receiving, !hosting(), !viewing, suspended.isEmpty, unlocked else {
            return pause()
        }
        guard timer == nil else { return }
        seen = token
        // The time observed unchanged is a conservative lower bound on age.
        changed = ProcessInfo.processInfo.systemUptime
        // Leave over half of 300 ms for delivery. Coalesce idle wakes and only
        // fetch types and data when the counter moves.
        let poll = Timer(timeInterval: 0.125, target: self, selector: #selector(checkCopy(_:)), userInfo: nil, repeats: true)
        poll.tolerance = 0.015
        timer = poll
        RunLoop.main.add(poll, forMode: .common)
        receiver.setClipboardActive(active: true)
    }

    @objc private func checkCopy(_ poll: Timer) {
        let current = token
        guard timer === poll, current != seen else { return }
        guard !hosting(), unlocked else { return pause() }
        seen = current
        guard !ClipboardCopy.isOwnWrite(current, written: written) else { return }
        written = nil
        changed = ProcessInfo.processInfo.systemUptime
        var text: String?
        if let items = NSPasteboard.general.pasteboardItems,
           ClipboardCopy.mayRead(items.map({ $0.types.map(\.rawValue) })), token == current {
            text = items.first?.string(forType: .string)
        }
        guard timer === poll, seen == current else { return }
        guard !hosting(), unlocked else { return pause() }
        receiver?.clipboardCopied(text: ClipboardCopy.eligible(text, token: current, after: token), token: current)
    }

    private func local() -> ClipboardLocal {
        let current = token
        guard timer != nil, !hosting(), unlocked, current == seen, let changed else {
            return ClipboardLocal(token: current, ageMs: nil)
        }
        return ClipboardLocal(token: current, ageMs: UInt64((ProcessInfo.processInfo.systemUptime - changed) * 1000))
    }

    private func write(_ text: String, expected: UInt64) -> Bool {
        let board = NSPasteboard.general
        guard timer != nil, !hosting(), unlocked, seen == expected, token == expected else { return false }
        // Claim the pasteboard once. Never attribute a competing app's count to us.
        let claimed = board.declareTypes([.string], owner: nil)
        written = UInt64(bitPattern: Int64(claimed))
        guard board.changeCount == claimed, board.setString(text, forType: .string),
              board.changeCount == claimed else { return false }
        seen = UInt64(bitPattern: Int64(claimed))
        return true
    }

    private final class Listener: ClipboardListener, @unchecked Sendable {
        private weak var owner: DropReceiver?
        init(_ receiver: DropReceiver) { owner = receiver }

        func local() -> ClipboardLocal {
            if Thread.isMainThread { return MainActor.assumeIsolated { readLocal() } }
            return DispatchQueue.main.sync { readLocal() }
        }

        @MainActor private func readLocal() -> ClipboardLocal {
            guard let owner, owner === UniversalClipboard.shared.receiver else {
                return ClipboardLocal(token: 0, ageMs: nil)
            }
            return UniversalClipboard.shared.local()
        }

        func write(text: String, expectedToken: UInt64, sourceKey: Data) -> Bool {
            DispatchQueue.main.sync {
                guard let owner, owner === UniversalClipboard.shared.receiver else { return false }
                return UniversalClipboard.shared.write(text, expected: expectedToken)
            }
        }
    }
}
