import SwiftUI

struct ClipboardView: View {
    let session: ClientSession
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section("Send to the computer") {
                    PasteButton(payloadType: String.self, onPaste: session.pasteToHost)
                        .accessibilityLabel("Paste text to the computer's clipboard")
                }
                Section("Get from the computer") {
                    Button("Copy the computer's clipboard here", systemImage: "arrow.down.doc", action: session.fetchClipboard)
                        .accessibilityIdentifier("fetchClipboard")
                    Text(session.clipboardText ?? "No clipboard text received.")
                        .textSelection(.enabled)
                        .accessibilityIdentifier("hostClipboardText")
                    Button("Copy to this device", systemImage: "doc.on.doc", action: session.copyClipboard)
                        .disabled(session.clipboardText == nil)
                }
                Text("Clipboard text moves only when you tap one of these, up to 64 KB at a time. iOS asks before any app reads your clipboard, so sending stays a tap.")
                    .foregroundStyle(.secondary)
            }
            .navigationTitle("Clipboard")
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done", action: dismiss.callAsFunction) } }
        }
    }
}
