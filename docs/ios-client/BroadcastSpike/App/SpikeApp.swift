import Network
import ReplayKit
import SwiftUI

@main
struct SpikeApp: App {
    var body: some Scene {
        WindowGroup { SpikeView() }
    }
}

/// Holds the system picker so a normal, visible button can trigger it.
@MainActor
final class PickerHolder {
    let picker: RPSystemBroadcastPickerView = {
        let picker = RPSystemBroadcastPickerView(frame: CGRect(x: 0, y: 0, width: 1, height: 1))
        picker.preferredExtension = "dev.orchardpane.spike.broadcast"
        picker.showsMicrophoneButton = false
        return picker
    }()

    func present() {
        for case let button as UIButton in picker.subviews {
            button.sendActions(for: .allTouchEvents)
        }
    }
}

struct PickerHost: UIViewRepresentable {
    let holder: PickerHolder

    func makeUIView(context: Context) -> RPSystemBroadcastPickerView { holder.picker }

    func updateUIView(_ uiView: RPSystemBroadcastPickerView, context: Context) {}
}

struct SpikeView: View {
    @State private var browser: NWBrowser?
    @State private var found = "searching local network..."
    private let holder = PickerHolder()

    var body: some View {
        VStack(spacing: 24) {
            Text("Memory spike for a screen-sharing extension")
                .font(.headline)
                .foregroundStyle(.white)
            Button {
                holder.present()
            } label: {
                Text("Start broadcast")
                    .font(.title3.bold())
                    .padding(.horizontal, 28)
                    .padding(.vertical, 14)
                    .background(Color.blue, in: Capsule())
                    .foregroundStyle(.white)
            }
            PickerHost(holder: holder).frame(width: 1, height: 1)
            Text(found).font(.footnote).foregroundStyle(.gray)
        }
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.black)
        .onAppear {
            // Browsing triggers the Local Network permission prompt for the app.
            let browser = NWBrowser(for: .bonjour(type: "_orchardspike._tcp", domain: nil), using: .tcp)
            browser.stateUpdateHandler = { state in
                Task { @MainActor in found = "local network: \(state)" }
            }
            browser.browseResultsChangedHandler = { results, _ in
                Task { @MainActor in found = "services seen: \(results.count)" }
            }
            browser.start(queue: .main)
            self.browser = browser
        }
    }
}
