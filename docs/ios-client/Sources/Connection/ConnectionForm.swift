import OrchardStreamCore
import SwiftUI

struct ConnectionForm: View {
    @Bindable var session: ClientSession
    @State private var showsStreamSettings = false
    // Typing an address is the fallback, so it stays folded away once there is a
    // saved device to lead with.
    @State private var showsAddress = false

    var body: some View {
        Form {
            HostLibraryView(session: session, showsAddress: $showsAddress)
            Section {
                DisclosureGroup("Connect by address", isExpanded: $showsAddress) {
                    TextField("Remote address", text: $session.settings.host)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .accessibilityIdentifier("hostAddress")
                        .onChange(of: session.settings.host) {
                            if session.settings.host != session.settings.serviceName { session.settings.serviceName = nil }
                        }
                    if session.settings.paired {
                        Button("Pair with this host", systemImage: "person.badge.key") {
                            session.pair()
                        }
                        .disabled(session.isConnecting)
                        .accessibilityIdentifier("pairDeviceButton")
                        TextField("Long code from an older host", text: $session.pairingCode)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .accessibilityIdentifier("pairingCode")
                        Text("Start “Add a device” on the host, then pair. Both screens show the same code and emblem. A long code from an older host is upgraded to a device identity when you connect.")
                            .foregroundStyle(.secondary)
                    } else {
                        Text("Compatibility connections have no encryption or host authentication. Use a trusted private network.")
                            .foregroundStyle(.secondary)
                    }
                    Button("Connect", systemImage: "play.fill", action: session.connect)
                        .disabled(!session.settings.isValid || session.isConnecting)
                        .accessibilityIdentifier(session.library.hosts.isEmpty ? "connectButton" : "addressConnectButton")
                    if session.isConnecting && session.library.hosts.isEmpty { ProgressView(session.status) }
                    if !session.notice.isEmpty && session.library.hosts.isEmpty { Text(session.notice).foregroundStyle(.secondary) }
                }
                DisclosureGroup("Connection options") {
                    if session.settings.serviceName == nil {
                        TextField("Port", value: $session.settings.port, format: .number.grouping(.never))
                            .keyboardType(.numberPad)
                    }
                    Picker("Connection security", selection: $session.settings.paired) {
                        Text("Paired · encrypted").tag(true)
                        Text("Compatibility · unencrypted").tag(false)
                    }
                    Toggle("Try UDP video", isOn: $session.settings.udp)
                    if session.settings.udp {
                        Text("UDP keeps latency low on a local network. If the phone cannot reach the host over UDP, reconnect over TCP.")
                            .foregroundStyle(.secondary)
                    }
                    Picker("Codec", selection: $session.settings.codec) {
                        ForEach(VideoCodec.allCases) { codec in Text(codec.name).tag(codec) }
                    }
                }
                Button("Stream settings", systemImage: "slider.horizontal.3") { showsStreamSettings = true }
            } footer: {
                Text("The host chooses the final size and frame rate.")
            }
            Section("Touch controls") {
                Text("Tap to click, drag to move with the left button held, and hold then release to right-click. Slide two fingers to scroll. Pinch to zoom; slide two fingers while zoomed to pan. Trackpad mode moves the pointer without clicking.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 0, leading: 4, bottom: 0, trailing: 4))
            }
        }
        .disabled(session.isConnecting)
        .onAppear { if session.library.hosts.isEmpty { showsAddress = true } }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button("New connection", systemImage: "plus") {
                    session.newHost()
                    showsAddress = true
                }
            }
        }
        .sheet(isPresented: $showsStreamSettings) {
            NavigationStack {
                Form {
                    Section("Device name") { TextField("Device name", text: $session.profileName) }
                    StreamSettingsView(session: session)
                }
                .navigationTitle("Stream settings")
                .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { showsStreamSettings = false } } }
            }
        }
    }
}
