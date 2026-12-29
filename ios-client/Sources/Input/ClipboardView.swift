import OynaStreamCore
import SwiftUI

struct ClipboardView: View {
    let session: ClientSession
    @State private var syncOn = ClipboardSyncSetting.isOn

    var body: some View {
        Form {
            if session.clipboardSyncOffered {
                Section {
                    Toggle("Share clipboard with my devices", isOn: $syncOn)
                        .onChange(of: syncOn) { session.setClipboardSync(syncOn) }
                        .accessibilityIdentifier("clipboardSyncToggle")
                } footer: {
                    Text(syncOn
                         ? "What the computer copies is ready to paste here. What you copy here goes with one tap on Paste, because iOS asks before an app reads your clipboard."
                         : "Off. Text moves only when you tap below.")
                }
            }
            Section("Send to the computer") {
                PasteButton(payloadType: PastedItem.self) { items in session.pasteToHost(items) }
                    .accessibilityLabel("Paste to the computer's clipboard")
            }
            Section {
                Button("Copy the computer's clipboard here", systemImage: "arrow.down.doc", action: session.fetchClipboard)
                    .accessibilityIdentifier("fetchClipboard")
                Text(session.clipboardText ?? String(localized: "No clipboard text received."))
                    .foregroundStyle(session.clipboardText == nil ? Color.secondary : Color.primary)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("hostClipboardText")
                Button("Copy to this device", systemImage: "doc.on.doc", action: session.copyClipboard)
                    .disabled(session.clipboardText == nil)
            } header: {
                Text("Get from the computer")
            } footer: {
                if !(session.clipboardSyncOffered && syncOn) {
                    Text("The clipboard moves only when you tap one of these. iOS asks before any app reads your clipboard, so sending stays a tap.")
                }
            }
            // This sheet covers the session's message row.
            if let message = session.message {
                Section {} footer: {
                    Text(verbatim: message).accessibilityIdentifier("clipboardMessage")
                }
            }
        }
        .tint(Color.oynaAccent)
        .navigationBarTitleDisplayMode(.inline)
        .navigationTitle("Clipboard")
    }
}
