import SwiftUI

struct ClipboardView: View {
    let session: ClientSession

    var body: some View {
        Form {
            Section("Send to host") {
                PasteButton(payloadType: String.self, onPaste: session.pasteToHost)
                    .accessibilityLabel("Paste text to host clipboard")
            }
            Section {
                Button("Fetch host clipboard", systemImage: "arrow.down.doc", action: session.fetchClipboard)
                    .accessibilityIdentifier("fetchClipboard")
                Text(session.clipboardText ?? String(localized: "No clipboard text received."))
                    .foregroundStyle(session.clipboardText == nil ? Color.secondary : Color.primary)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("hostClipboardText")
                Button("Copy to this device", systemImage: "doc.on.doc", action: session.copyClipboard)
                    .disabled(session.clipboardText == nil)
            } header: {
                Text("Receive from host")
            } footer: {
                Text("Clipboard transfers happen only when you choose an action. Text is limited to 64 KB.")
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
