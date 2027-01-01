import OynaStreamCore
import SwiftUI
import os
import UIKit
import UniformTypeIdentifiers

/// The phone only receives. Keep the write count across receiver restarts.
@MainActor
final class UniversalClipboard: ObservableObject {
    @Published private(set) var ages: [Data: UInt64] = [:]
    private var receiver: DropReceiver?
    private var listener: Listener?
    private var refreshTask: Task<Void, Never>?
    private var written: Int? {
        get { UserDefaults.standard.object(forKey: "universalClipboardChangeCount") as? Int }
        set { UserDefaults.standard.set(newValue, forKey: "universalClipboardChangeCount") }
    }
    private var active = false
    private var fetching = false
    private var request: (key: Data, token: UInt64, deadline: ContinuousClock.Instant)?
    private weak var session: ClientSession?
    private var phase: ScenePhase = .background
    private var locking = false

    var isOwnCopy: Bool { written == UIPasteboard.general.changeCount }

    func attach(_ next: DropReceiver?, _ receiving: Bool) {
        if receiver !== next {
            receiver?.setClipboardActive(active: false)
            request = nil
            active = false
            receiver = next
            listener = nil
            if let next {
                let bridge = Listener()
                listener = bridge
                next.startMobileClipboard(listener: bridge, notices: bridge)
            }
        }
        update(receiving: receiving)
    }

    func scene(_ phase: ScenePhase, session: ClientSession) {
        self.phase = phase
        self.session = session
        update()
    }

    private var available: Bool {
        guard let session else { return false }
        return !session.isConnecting && !session.isConnected && !session.isForgotten
            && !ScreenShare.shared.isOn && !locking && UIApplication.shared.isProtectedDataAvailable
            && PhoneDrop.center.receives
    }

    private var canPaste: Bool {
        active && phase == .active && UIApplication.shared.applicationState == .active && available
    }

    func update(receiving: Bool = true, unlocked: Bool? = nil) {
        if let unlocked { locking = !unlocked }
        // A transient interruption preserves notices but never authorizes a write.
        active = receiver != nil && receiving && available
            && (phase == .active || (phase == .inactive && active))
        if !active { request = nil }
        receiver?.setClipboardActive(active: active)
        refresh()
    }

    func refresh() {
        refreshTask?.cancel()
        let notices = active ? receiver?.clipboardNotices() ?? [] : []
        ages = Dictionary(uniqueKeysWithValues: notices.map { ($0.publicKey, $0.ageMs) })
        // Refresh at the next age boundary or expiry, even without another announcement.
        let delay = notices.map {
            min($0.leftMs, ClipboardCopy.isJustNow(ageMs: $0.ageMs) ? 60_000 - $0.ageMs : $0.leftMs)
        }.min()
        guard let delay else { return }
        refreshTask = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(max(1, Int(delay)))) } catch { return }
            self?.refresh()
        }
    }

    func paste(_ key: Data, completion: @escaping (Bool) -> Void) {
        guard !fetching else { return }
        guard canPaste, let receiver else { return completion(false) }
        fetching = true
        request = (key, UInt64(UIPasteboard.general.changeCount), .now + .seconds(3))
        Task {
            let copied = await Task.detached(priority: .userInitiated) {
                receiver.pasteClipboard(publicKey: key)
            }.value
            fetching = false
            request = nil
            refresh()
            completion(copied)
        }
    }

    private final class Listener: ClipboardListener, ClipboardNoticeListener, Sendable {
        func noticesChanged() {
            Task { @MainActor in
                let owner = PhoneDrop.clipboard
                if owner.listener === self { owner.refresh() }
            }
        }

        func local() -> ClipboardLocal {
            let unknown = ClipboardLocal(token: 0, ageMs: nil)
            return onMain(fallback: unknown) { owner, _ in
                guard owner.canPaste, let request = owner.request,
                      UInt64(UIPasteboard.general.changeCount) == request.token else { return unknown }
                return ClipboardLocal(token: request.token, ageMs: 0)
            }
        }

        func write(text: String, expectedToken: UInt64, sourceKey: Data) -> Bool {
            onMain(fallback: false) { owner, deadline in
                guard let request = owner.request, request.key == sourceKey, request.token == expectedToken,
                      owner.canPaste, (try? PhoneDrop.center.universalClipboard(sourceKey)) == true else { return false }
                let board = UIPasteboard.general
                guard ClipboardCopy.mayPaste(active: owner.canPaste, expected: expectedToken,
                                             current: UInt64(board.changeCount)),
                      ContinuousClock.now < request.deadline, DispatchTime.now() < deadline else { return false }
                board.setItems([[UTType.utf8PlainText.identifier: text]], options: [.localOnly: true])
                guard UInt64(board.changeCount) != expectedToken else { return false }
                owner.written = board.changeCount
                ClipboardSyncSetting.lastSyncedChangeCount = owner.written
                return true
            }
        }

        private func onMain<T: Sendable>(fallback: T,
            _ body: @escaping @MainActor @Sendable (UniversalClipboard, DispatchTime) -> T) -> T {
            guard !Thread.isMainThread else { return fallback }
            let deadline = DispatchTime.now() + .milliseconds(500)
            let done = DispatchSemaphore(value: 0)
            let result = OSAllocatedUnfairLock(initialState: fallback)
            DispatchQueue.main.async {
                defer { done.signal() }
                let owner = PhoneDrop.clipboard
                guard owner.listener === self, DispatchTime.now() < deadline else { return }
                let value = body(owner, deadline)
                result.withLock { $0 = value }
            }
            guard done.wait(timeout: deadline) == .success else { return fallback }
            return result.withLock { $0 }
        }
    }
}
