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
            Text("What Oyna stores on this Mac")
                .font(.title3.bold())
            Text("Nothing here leaves this Mac unless you send it.")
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
                Button("Reveal Folder") {
                    if let first = items.first {
                        NSWorkspace.shared.activateFileViewerSelecting([first.location])
                    }
                }
                Spacer()
                Button("Forget Everything…", role: .destructive) { forget() }
            }
        }
        .padding(20)
        .frame(width: 560, height: 420)
        .onAppear { items = StoredData.items() }
    }

    private func forget() {
        let alert = NSAlert()
        alert.messageText = "Forget everything on this Mac?"
        alert.informativeText = """
            This Mac's identity, its trusted-device list and its logs will be deleted, and \
            setup starts again from the beginning.

            Other devices keep a stale entry for this Mac until you remove it there.
            """
        alert.addButton(withTitle: "Forget Everything")
        alert.addButton(withTitle: "Cancel")
        alert.alertStyle = .critical
        guard alert.runModal() == .alertFirstButtonReturn else { return }

        do {
            try ForgetEverything.run()
            items = StoredData.items()
            forgetError = nil
            let done = NSAlert()
            done.messageText = "Everything forgotten"
            done.informativeText = "Quit and open Oyna Host again to set it up from scratch."
            done.addButton(withTitle: "OK")
            done.runModal()
        } catch ForgetEverything.Failure.cancelled {
            forgetError = nil
        } catch {
            forgetError = "\(error)"
        }
    }
}
