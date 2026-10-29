import OrchardStreamCore
import SwiftUI

struct ConnectionForm: View {
    @Bindable var session: ClientSession

    var body: some View {
        Form {
            Section {
                HStack {
                    Spacer()
                    OrchardLogoView(size: 38, showSubtitle: true)
                        .padding(.vertical, 8)
                    Spacer()
                }
            }
            .listRowBackground(Color.clear)

            Section {
                TextField("Host name", text: $session.profileName)
                TextField("Address", text: $session.settings.host)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .accessibilityIdentifier("hostAddress")
                    .onChange(of: session.settings.host) {
                        if session.settings.host != session.settings.serviceName { session.settings.serviceName = nil }
                    }
                if session.settings.serviceName == nil {
                    TextField("Port", value: $session.settings.port, format: .number.grouping(.never))
                        .keyboardType(.numberPad)
                }
                Picker("Connection security", selection: $session.settings.paired) {
                    Text("Paired · encrypted").tag(true)
                    Text("Compatibility · unencrypted").tag(false)
                }
                if session.settings.paired {
                    SecureField("Host pairing code", text: $session.pairingCode)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("pairingCode")
                    Text("Paste the pairing code from your host. Saved keys stay in this device's Keychain.")
                        .foregroundStyle(.secondary)
                } else {
                    Text("Compatibility connections have no encryption or host authentication. Use a trusted private network.")
                        .foregroundStyle(.secondary)
                }
                Toggle("Try UDP video", isOn: $session.settings.udp)
                if session.settings.udp {
                    Text("UDP keeps latency low on a local network. If the phone cannot reach the host over UDP, reconnect over TCP.")
                        .foregroundStyle(.secondary)
                }
                Picker("Codec", selection: $session.settings.codec) {
                    ForEach(VideoCodec.allCases) { codec in Text(codec.name).tag(codec) }
                }
            } header: {
                Text("Connect to a host")
            } footer: {
                Text("Choose a saved or nearby host below, or enter its address. The host chooses the final size and frame rate.")
            }
            Section {
                Button("Connect", systemImage: "play.fill", action: session.connect)
                    .disabled(!session.settings.isValid || session.isConnecting)
                    .accessibilityIdentifier("connectButton")
                if session.isConnecting { ProgressView(session.status) }
                if !session.notice.isEmpty { Text(session.notice).foregroundStyle(.secondary) }
            }
            StreamSettingsView(session: session)
            HostLibraryView(session: session)
            Section("Touch controls") {
                Text("Tap to click, drag to move with the left button held, and hold then release to right-click. Slide two fingers to scroll. Pinch to zoom; slide two fingers while zoomed to pan. Trackpad mode moves the pointer without clicking.")
            }
        }
        .disabled(session.isConnecting)
    }
}
