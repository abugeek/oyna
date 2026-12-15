import SwiftUI
import VisionKit

/// Scan to pair (docs/design/scan-to-pair.md): the camera reads the QR another
/// Oyna device shows and hands its oyna:// link to the same path a camera-app
/// scan takes. Scanning is the answer, so nothing else is asked here.
struct ScanSheet: View {
    let onLink: (URL) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var rejected = false

    /// False on devices without a camera or where the person turned it off.
    static var isAvailable: Bool {
        DataScannerViewController.isSupported && DataScannerViewController.isAvailable
    }

    var body: some View {
        NavigationStack {
            ZStack(alignment: .bottom) {
                QRScanner { payload in
                    guard payload.hasPrefix("oyna://") || payload.contains("/p#"),
                          let url = URL(string: payload)
                    else {
                        rejected = true
                        return
                    }
                    dismiss()
                    onLink(url)
                }
                .ignoresSafeArea()
                Text(rejected ? "That's not an Oyna code. Scan the code on the other device's screen."
                              : "Point at the code on the other device's screen.")
                    .font(.callout)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 18).padding(.vertical, 12)
                    .glassEffect(.regular, in: .capsule)
                    .padding(24)
                    .animation(.default, value: rejected)
            }
            .navigationTitle("Scan to add")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
            }
        }
    }
}

/// VisionKit's live scanner, reading QR codes only, reporting each payload once.
private struct QRScanner: UIViewControllerRepresentable {
    let onPayload: (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            recognizesMultipleItems: false,
            isHighFrameRateTrackingEnabled: false,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        try? scanner.startScanning()
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
    }

    func makeCoordinator() -> Coordinator { Coordinator(onPayload: onPayload) }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let onPayload: (String) -> Void
        private var seen: Set<String> = []

        init(onPayload: @escaping (String) -> Void) { self.onPayload = onPayload }

        func dataScanner(_ scanner: DataScannerViewController, didAdd addedItems: [RecognizedItem],
                         allItems: [RecognizedItem]) {
            for item in addedItems {
                guard case .barcode(let barcode) = item,
                      let payload = barcode.payloadStringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
                      payload.count <= 2048, seen.insert(payload).inserted
                else { continue }
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                onPayload(payload)
                return
            }
        }
    }
}
