import SwiftUI
import OynaHostKit

/// Two-minute window that shows a pairing offer is open and when it ends.
///
/// The other device compares its code with the one the host shows in
/// `AppPrompter`'s pairing alert; this window exists so the person at the Mac
/// knows the offer is live and can see how long it lasts.
struct PairingWindow: View {
    let expiresAt: Date
    /// The code a phone scans, as it is now, or `nil` when the host could not make one.
    ///
    /// A host that cannot draw a code still pairs: the person compares the six
    /// digits instead, which is what this window did before there was a QR.
    ///
    /// Asked every second, because the code changes every 30 seconds and a
    /// phone refuses an old one.
    var currentQr: () -> QrModules?

    @State private var qr: QrModules?
    @State private var remaining: TimeInterval = 0

    var body: some View {
        VStack(spacing: 14) {
            Text(L("pairing_window.title", "Ready to pair"))
                .font(.title3.bold())
            if let qr, remaining > 0 {
                QrCodeView(matrix: qr)
                    .frame(width: 220, height: 220)
                    .frame(maxWidth: .infinity)
                Text(L("pairing_window.scan",
                       "Scan this with the Oyna app on your other device, or choose this Mac and compare the code it shows."))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            } else if remaining > 0 {
                Text(L("pairing_window.instructions",
                       "On your other device, choose this Mac and compare the code it shows."))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 6) {
                Image(systemName: "timer")
                    .foregroundStyle(.secondary)
                Text(remaining > 0
                     ? LF("pairing_window.closes_in", "Code expires in %@", timeText)
                     : L("pairing_window.closed", "This code has expired. Close this window and choose Add a device… for a new one."))
                    .monospacedDigit()
            }
        }
        .multilineTextAlignment(.center)
        .padding(24)
        .frame(width: 420)
        .onAppear { tick() }
        .onReceive(Timer.publish(every: 1, on: .main, in: .common).autoconnect()) { _ in
            tick()
        }
    }

    private var timeText: String {
        let seconds = max(0, Int(remaining.rounded(.up)))
        return String(format: "%d:%02d", seconds / 60, seconds % 60)
    }

    private func tick() {
        remaining = expiresAt.timeIntervalSinceNow
        let latest = remaining > 0 ? currentQr() : nil
        if latest != qr { qr = latest }
    }
}
