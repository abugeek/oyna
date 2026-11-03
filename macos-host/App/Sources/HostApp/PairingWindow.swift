import SwiftUI
import OynaHostKit

/// Two-minute window that shows a pairing offer is open and when it ends.
///
/// The other device compares its code with the one the host shows in
/// `AppPrompter`'s pairing alert; this window exists so the person at the Mac
/// knows the offer is live and can see how long it lasts.
struct PairingWindow: View {
    let expiresAt: Date

    @State private var remaining: TimeInterval = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(L("pairing_window.title", "Ready to pair"))
                .font(.title3.bold())
            Text(L("pairing_window.instructions",
                   "On your other device, choose this Mac and compare the code it shows."))
                .foregroundStyle(.secondary)
            HStack(spacing: 6) {
                Image(systemName: "timer")
                    .foregroundStyle(.secondary)
                Text(remaining > 0
                     ? LF("pairing_window.closes_in", "Offer closes in %@", timeText)
                     : L("pairing_window.closed", "Offer closed"))
                    .monospacedDigit()
            }
        }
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
    }
}
