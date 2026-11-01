import SwiftUI

struct ClipboardView: View {
    let session: ClientSession
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section("Send to host") {
                    PasteButton(payloadType: String.self, onPaste: session.pasteToHost)
                        .accessibilityLabel("Paste text to host clipboard")
                }
                Section("Receive from host") {
                    Button("Fetch host clipboard", systemImage: "arrow.down.doc", action: session.fetchClipboard)
                        .accessibilityIdentifier("fetchClipboard")
                    Text(session.clipboardText ?? "No clipboard text received.")
                        .textSelection(.enabled)
                        .accessibilityIdentifier("hostClipboardText")
                    Button("Copy to this device", systemImage: "doc.on.doc", action: session.copyClipboard)
                        .disabled(session.clipboardText == nil)
                }
                Text("Clipboard transfers happen only when you choose an action. Text is limited to 64 KB.")
                    .foregroundStyle(.secondary)
            }
            .navigationTitle("Clipboard")
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done", action: dismiss.callAsFunction) } }
        }
    }
}
