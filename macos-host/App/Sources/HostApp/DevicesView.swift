import AppKit
import OynaHostFfi
import OynaHostKit
import SwiftUI

/// The one window that makes the Mac app a viewer as well as a host.
struct DevicesView: View {
    @ObservedObject var model: ViewerModel

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Devices")
                .font(.title2.bold())
            Text("Watch and control another computer. Oyna can keep sharing this Mac's screen at the same time.")
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            List(model.hosts, selection: $model.selected) { host in
                VStack(alignment: .leading, spacing: 2) {
                    Text(host.name).font(.body.weight(.medium))
                    Text("\(host.host):\(host.port) · \(host.role) · \(host.security)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .padding(.vertical, 2)
                .tag(host)
            }
            .frame(minHeight: 220)
            .onChange(of: model.selected) { choice in
                if let choice { model.address = choice.host }
            }

            TextField("Address", text: $model.address)
                .textFieldStyle(.roundedBorder)
            TextField("Pairing code (only for an older host)", text: $model.pairingCode)
                .textFieldStyle(.roundedBorder)

            HStack(spacing: 10) {
                Button(model.isScanning ? "Looking…" : "Refresh") { model.scan() }
                    .disabled(model.isScanning)
                Button("Pair…") { model.pair() }
                Button(model.isConnecting ? "Connecting…" : "Connect") { model.connect() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(model.isConnecting)
                if model.connectedHost != nil {
                    Button("Disconnect") { model.disconnect() }
                }
                Spacer()
            }

            Text(model.status)
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if model.connectedHost != nil {
                Text("The session window forwards the pointer and keyboard. ⌘C and ⌘V act on the remote computer; the host's clipboard arrives in this Mac's clipboard.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(24)
        .frame(width: 620, height: 600)
        .onAppear { model.scan() }
        .sheet(item: $model.pairing) { prompt in
            ViewerPairingSheet(prompt: prompt) { choice in
                model.answerPairing(choice)
            }
        }
    }
}

/// The comparison: both screens must show the same digits and the same four
/// emblems. Typed pairing is the escape hatch when only one screen is visible.
struct ViewerPairingSheet: View {
    let prompt: ViewerPairingPrompt
    let onAnswer: (PairingChoice) -> Void
    @State private var typing = false
    @State private var typed = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Compare the codes")
                .font(.title3.bold())
            Text("Pairing with \(prompt.peerName). Only continue if both screens show the same code and picture.")
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Text(grouped(prompt.digits))
                .font(.system(size: 42, weight: .bold, design: .monospaced))
                .frame(maxWidth: .infinity, alignment: .center)
                .accessibilityLabel("Pairing code \(prompt.digits)")
            EmblemRepresentable(shapes: prompt.shapes, colors: prompt.colors)
                .frame(width: 206, height: 44)
                .frame(maxWidth: .infinity, alignment: .center)
            if typing {
                TextField("Six digits shown on the other computer", text: $typed)
                    .textFieldStyle(.roundedBorder)
            }
            HStack {
                Button("They don't match") { onAnswer(.reject) }
                Spacer()
                if typing {
                    Button("Use this code") {
                        onAnswer(.enterCode(code: typed.trimmingCharacters(in: .whitespacesAndNewlines)))
                    }
                    .disabled(typed.count < 4)
                } else {
                    Button("Type the code instead") { typing = true }
                }
                Button("They match") { onAnswer(.accept) }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(24)
        .frame(width: 520)
    }

    private func grouped(_ digits: String) -> String {
        guard digits.count == 6 else { return digits }
        return "\(digits.prefix(3)) \(digits.suffix(3))"
    }
}

/// SwiftUI has no sample-buffer layer host; this is layout only.
struct EmblemRepresentable: NSViewRepresentable {
    let shapes: [UInt8]
    let colors: [UInt8]

    func makeNSView(context: Context) -> EmblemView {
        EmblemView(shapes: shapes, colors: colors)
    }

    func updateNSView(_ view: EmblemView, context: Context) {}
}

/// One Devices window, reopened rather than duplicated.
@MainActor
final class DevicesWindowController {
    static let shared = DevicesWindowController()
    private var window: NSWindow?
    private let model = ViewerModel()

    func sendFiles() {
        guard model.session != nil else {
            show()
            model.status = "Connect to a computer first, then choose Send Files…"
            return
        }
        model.chooseAndSendFiles()
    }

    func show() {
        if let window {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        let window = NSWindow(
            contentViewController: NSHostingController(rootView: DevicesView(model: model))
        )
        window.title = "Devices"
        window.styleMask = [.titled, .closable, .miniaturizable]
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}
