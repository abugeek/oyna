import OynaStreamCore
import SwiftUI

/// "What's stored": every item this app keeps, its size, and where it lives.
///
/// Plan 14 D. Placed behind a row in Settings rather than shown at every launch: it
/// answers a question, and a person asks it rarely.
struct StoredDataView: View {
    @State private var items: [StoredItem] = []
    @Environment(\.dismiss) private var dismiss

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

            HStack {
                Button(L("stored.reveal_folder", "Reveal Folder")) {
                    if let first = items.first {
                        NSWorkspace.shared.activateFileViewerSelecting([first.location])
                    }
                }
                Spacer()
                Button(L("devices.done", "Done")) { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 560, height: 420)
        .onAppear { items = StoredData.items() }
    }
}
