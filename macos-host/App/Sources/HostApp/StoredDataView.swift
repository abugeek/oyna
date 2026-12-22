import OynaStreamCore
import SwiftUI

/// "What's stored": every item this app keeps, its size, and where it lives.
///
/// Plan 14 D. Placed behind a menu item rather than shown at every launch: it
/// answers a question, and a person asks it rarely.
struct StoredDataView: View {
    @State private var items: [StoredItem] = []
    @State private var forgetError: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(L("stored.title", "What Oyna stores on this Mac"), systemImage: "internaldrive")
                .font(OynaFont.title2)
            Text(L("stored.subtitle", "Nothing here leaves this Mac unless you send it."))
                .foregroundStyle(.secondary)

            List(items) { item in
                VStack(alignment: .leading, spacing: 3) {
                    HStack {
                        Text(item.name).font(.body.weight(.medium))
                        Spacer()
                        Text(item.sizeText).foregroundStyle(.secondary)
                    }
                    Text(item.detail).font(.caption).foregroundStyle(.secondary)
                    Text(item.location.deletingLastPathComponent().path)
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                        .textSelection(.enabled)
                }
                .padding(.vertical, 2)
            }
            .frame(minHeight: 200)

            if let forgetError {
                Text(forgetError)
                    .font(.caption)
                    .foregroundStyle(Color.red)
            }

            HStack {
                Button(L("stored.reveal_folder", "Reveal Folder")) {
                    if let first = items.first {
                        NSWorkspace.shared.activateFileViewerSelecting([first.location])
                    }
                }
                Spacer()
                Button(L("stored.forget_button", "Forget Everything…"), role: .destructive) { forget() }
            }
        }
        .padding(20)
        .frame(width: 560, height: 420)
        .onAppear { items = StoredData.items() }
    }

    private func forget() {
        let alert = NSAlert()
        alert.messageText = L("stored.forget_title", "Forget everything on this Mac?")
        alert.informativeText = L(
            "stored.forget_message",
            "This Mac's identity, its saved devices and My Devices list, and its logs will be deleted, and setup starts again from the beginning.\n\nYour other My Devices keep a stale entry for this Mac until you remove it there.")
        alert.addButton(withTitle: L("stored.forget_confirm", "Forget Everything"))
        alert.addButton(withTitle: L("stored.cancel", "Cancel"))
        alert.alertStyle = .critical
        guard alert.runModal() == .alertFirstButtonReturn else { return }

        do {
            try ForgetEverything.run()
            items = StoredData.items()
            forgetError = nil
            let done = NSAlert()
            done.messageText = L("stored.forgotten_title", "Everything forgotten")
            done.informativeText = L("stored.forgotten_message",
                                     "Quit and open Oyna again to set it up from scratch.")
            done.addButton(withTitle: L("stored.ok", "OK"))
            done.runModal()
        } catch ForgetEverything.Failure.cancelled {
            forgetError = nil
        } catch {
            forgetError = "\(error)"
        }
    }
}
