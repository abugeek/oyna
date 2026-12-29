import OynaStreamCore
import SwiftUI

/// The small row under the session bar while files go to the other device.
///
/// It reads as one sentence to VoiceOver, and the progress is announced as a
/// percentage, so a person who cannot see the bar still knows how far it got.
struct FileTransferRow: View {
    let transfer: PhoneFileTransfer

    var body: some View {
        HStack(spacing: 10) {
            switch transfer.phase {
            case .idle:
                EmptyView()
            case .waiting:
                ProgressView().controlSize(.small)
                Text("Waiting for the other device to accept \(transfer.title)…")
                    .font(.footnote)
                cancelButton
            case .sending(let fraction):
                ProgressView(value: fraction)
                    .frame(minWidth: 80, maxWidth: 140)
                    .accessibilityLabel("Sending \(transfer.title)")
                    .accessibilityValue(Text(fraction, format: .percent.precision(.fractionLength(0))))
                Text(transfer.title).font(.footnote).lineLimit(1)
                cancelButton
            case .done(let saved):
                Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                    .accessibilityHidden(true)
                Text(saved == 1 ? "Sent 1 file." : "Sent \(saved) files.").font(.footnote)
                dismissButton
            case .failed(let message):
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                    .accessibilityHidden(true)
                Text(message).font(.footnote).fixedSize(horizontal: false, vertical: true)
                dismissButton
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 4)
        .glassEffect(.regular, in: .rect(cornerRadius: 22))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("fileTransferRow")
    }

    private var cancelButton: some View {
        Button("Cancel", role: .cancel) { transfer.cancel() }
            .font(.footnote.weight(.semibold))
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(Rectangle())
            .accessibilityIdentifier("cancelFileTransfer")
    }

    private var dismissButton: some View {
        Button("OK") { transfer.dismiss() }
            .font(.footnote.weight(.semibold))
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(Rectangle())
    }
}

/// The row under the session bar while the computer sends files here, then
/// where they went. Tapping a saved row opens them in the Files app.
struct IncomingFilesRow: View {
    let incoming: IncomingFiles
    let onCancel: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            switch incoming.phase {
            case .idle:
                EmptyView()
            case .receiving(let title, let fraction):
                ProgressView(value: fraction)
                    .frame(minWidth: 80, maxWidth: 140)
                    .accessibilityLabel("Receiving \(title)")
                    .accessibilityValue(Text(fraction, format: .percent.precision(.fractionLength(0))))
                Text(title).font(.footnote).lineLimit(1)
                Button("Stop", role: .cancel, action: onCancel)
                    .font(.footnote.weight(.semibold))
                    .accessibilityIdentifier("cancelIncomingFiles")
            case .saved(let count, let complete):
                Image(systemName: complete ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                    .foregroundStyle(complete ? .green : .orange)
                    .accessibilityHidden(true)
                Text(complete
                     ? (count == 1 ? "Saved 1 file to Oyna in Files." : "Saved \(count) files to Oyna in Files.")
                     : "Only \(count) of the files were saved to Oyna in Files.")
                    .font(.footnote)
                Button("Show") { incoming.openInFiles() }
                    .font(.footnote.weight(.semibold))
                    .accessibilityIdentifier("showReceivedFiles")
            case .failed(let message):
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                    .accessibilityHidden(true)
                Text(message).font(.footnote).fixedSize(horizontal: false, vertical: true)
                Button("OK") { incoming.dismiss() }
                    .font(.footnote.weight(.semibold))
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassEffect(.regular, in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("incomingFilesRow")
    }
}

/// Shown when something was copied on this phone since the last sync. iOS
/// asks before an app reads the clipboard, so sending it is the system Paste
/// button, which needs no extra question.
struct CopiedHereChip: View {
    let session: ClientSession

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "doc.on.clipboard").accessibilityHidden(true)
            Text("Send what you copied here?").font(.footnote)
            PasteButton(payloadType: PastedItem.self) { items in
                session.pasteToHost(items)
            }
            .labelStyle(.titleOnly)
            .controlSize(.small)
            Button("Not now") { session.dismissCopiedHere() }
                .font(.footnote.weight(.semibold))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassEffect(.regular, in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("copiedHereChip")
    }
}
