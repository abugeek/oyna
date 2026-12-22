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
