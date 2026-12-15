import AppKit
import Foundation
import OynaStreamCore
import SwiftUI

/// Who was on this Mac, and when. The banner says who is watching now; this
/// answers the question afterwards. The rules (a bounded list, stale rows
/// closed after a crash, control is sticky) live in Rust and are shared with
/// the Android and Windows hosts.
@MainActor
final class SessionHistoryStore: ObservableObject {
    static let shared = SessionHistoryStore()

    @Published private(set) var entries: [SessionRecord] = []

    private let history: SessionHistoryHandle
    /// The row each viewer on screen now writes to, by peer name.
    private var open: [String: UInt64] = [:]

    private static var fileURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("dev.oyna.hostapp/sessions.json")
    }

    private init() {
        let stored = (try? String(contentsOf: Self.fileURL, encoding: .utf8)) ?? ""
        history = SessionHistoryHandle.load(stored: stored)
        entries = history.entries()
    }

    /// Called with the full viewer list each time it changes.
    func update(viewers: [ViewerSession]) {
        let now = Set(viewers.map(\.peer))
        // A row opens once the engine has said who the viewer is, so the list
        // never shows a bare address as a name.
        for viewer in viewers where viewer.identified && open[viewer.peer] == nil {
            open[viewer.peer] = history.start(peer: viewer.displayName, kind: Self.kind(viewer.kind), control: viewer.canControl)
        }
        for viewer in viewers {
            if let id = open[viewer.peer], viewer.canControl {
                history.noteControl(id: id, control: true)
            }
        }
        for (peer, id) in open where !now.contains(peer) {
            history.end(id: id)
            open[peer] = nil
        }
        save()
    }

    private static func kind(_ word: String) -> SessionKindFfi {
        switch word {
        case "mine": return .mine
        case "saved": return .saved
        case "once": return .once
        default: return .guest
        }
    }

    func filesReceived(peer: String, saved: Int) {
        guard let id = open[peer], saved > 0 else { return }
        history.noteFiles(id: id, saved: UInt32(clamping: saved))
        save()
    }

    func clear() {
        history.clear()
        open = [:]
        save()
    }

    private func save() {
        entries = history.entries()
        let url = Self.fileURL
        try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? history.toJson().write(to: url, atomically: true, encoding: .utf8)
    }
}

/// The "Recent sessions" list: newest first, one line per visit.
struct SessionHistoryView: View {
    @ObservedObject var store = SessionHistoryStore.shared
    @State private var confirmsClear = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if store.entries.isEmpty {
                Text(L("history.empty", "No one has connected to this Mac yet."))
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .padding(32)
            } else {
                List(store.entries, id: \.id) { entry in
                    row(entry)
                }
                .listStyle(.inset)
                HStack {
                    Spacer()
                    Button(L("history.clear", "Clear History…"), role: .destructive) { confirmsClear = true }
                }
                .padding(12)
            }
        }
        .frame(minWidth: 420, minHeight: 320)
        .confirmationDialog(L("history.clear_title", "Clear the list of past sessions?"), isPresented: $confirmsClear) {
            Button(L("history.clear_confirm", "Clear"), role: .destructive) { store.clear() }
        } message: {
            Text(L("history.clear_message", "Saved devices stay. Only this list is emptied."))
        }
    }

    private func row(_ entry: SessionRecord) -> some View {
        let start = Date(timeIntervalSince1970: TimeInterval(entry.startedAt))
        return HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: entry.control ? "cursorarrow.rays" : "eye")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(entry.peer).font(.body)
                Text(detail(entry)).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            Text(start, format: .dateTime.day().month().hour().minute())
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    private func detail(_ entry: SessionRecord) -> String {
        var parts: [String] = []
        parts.append(entry.control
            ? L("history.control", "Used mouse and keyboard")
            : L("history.watch", "Watched only"))
        if let end = entry.endedAt {
            let minutes = max(1, Int((end - min(end, entry.startedAt)) / 60))
            parts.append(LF("history.minutes", "%d min", minutes))
        } else {
            parts.append(L("history.no_end", "End not recorded"))
        }
        if entry.filesReceived > 0 {
            parts.append(LF("history.files", "%d files received", Int(entry.filesReceived)))
        }
        return parts.joined(separator: " · ")
    }
}

@MainActor
final class SessionHistoryWindowController {
    static let shared = SessionHistoryWindowController()
    private var window: NSWindow?

    func show() {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let window = NSWindow(contentViewController: NSHostingController(rootView: SessionHistoryView()))
        window.title = L("history.title", "Recent Sessions")
        window.styleMask = [.titled, .closable, .resizable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
