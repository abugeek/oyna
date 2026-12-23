import OynaStreamCore
import SwiftUI

/// Every way to reach another device, behind the one "Add a device" button (§4):
/// scan its code, pick it nearby, help someone once, or type an address.
struct AddDeviceSheet: View {
    @Bindable var session: ClientSession
    /// Devices nearby that this one does not know yet.
    let nearby: [DeviceCardModel]
    let add: (DeviceCardModel) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var scans = false

    var body: some View {
        NavigationStack {
            Form {
                if ScanSheet.isAvailable {
                    Section {
                        Button("Scan a code", systemImage: "qrcode.viewfinder") { scans = true }
                            .accessibilityIdentifier("scanToAdd")
                    } footer: {
                        Text("On the other device, open Oyna and choose Add a device to show its code.")
                    }
                }
                NearbyRows(nearby: nearby, action: "Add") { card in
                    dismiss()
                    add(card)
                }
                Section("Other ways") {
                    NavigationLink {
                        AddressForm(session: session, once: true, nearby: nearby) { dismiss() }
                    } label: {
                        Label {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Help someone once")
                                Text("View only, after they allow it").font(.footnote).foregroundStyle(.secondary)
                            }
                        } icon: { Image(systemName: "person.2") }
                    }
                    .accessibilityIdentifier("helpOnce")
                    NavigationLink {
                        AddressForm(session: session) { dismiss() }
                    } label: {
                        Label("Open by address", systemImage: "network")
                    }
                    .accessibilityIdentifier("openByAddress")
                }
            }
            .tint(Color.oynaAccent)
            .navigationTitle("Add a device")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .fullScreenCover(isPresented: $scans) {
            ScanSheet { url in
                dismiss()
                session.handleOpenUrl(url, scanned: true)
            }
        }
    }
}

private struct NearbyRows: View {
    let nearby: [DeviceCardModel]
    let action: LocalizedStringKey
    let pick: (DeviceCardModel) -> Void

    var body: some View {
        Section("Nearby") {
            if nearby.isEmpty {
                HStack(spacing: 10) {
                    ProgressView()
                    Text("Looking nearby…").foregroundStyle(.secondary)
                }
            }
            ForEach(nearby) { card in
                Button { pick(card) } label: {
                    HStack {
                        Label { Text(card.name).foregroundStyle(Color.primary) } icon: { Image(systemName: card.symbol) }
                        Spacer()
                        Text(action)
                    }
                    .contentShape(Rectangle())
                }
            }
        }
    }
}

/// The same form as a sheet of its own, for the welcome tour.
struct AddressSheet: View {
    @Bindable var session: ClientSession
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            AddressForm(session: session) { dismiss() }
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                }
        }
    }
}

/// Keep edits local until a connection is requested. Cancelling must not
/// disconnect a session or replace the current device with a sample address.
struct AddressForm: View {
    @Bindable var session: ClientSession
    /// A one-time visit: the person there is asked, and nothing is saved.
    var once = false
    var nearby: [DeviceCardModel] = []
    /// Closes the sheet this form is in.
    let done: () -> Void
    @State private var address = ""
    @State private var port = String(ConnectionSettings.defaultPort)
    @State private var code = ""

    private var target: ConnectionSettings? {
        let host = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !host.contains(where: { $0.isWhitespace }), let number = Int(port) else { return nil }
        var settings = ConnectionSettings(arguments: [])
        settings.host = host
        settings.port = number
        return settings.isValid ? settings : nil
    }

    var body: some View {
        Form {
            if once {
                Section {
                    Text("The person there is asked first. You can watch their screen, and nothing is saved.")
                        .foregroundStyle(.secondary)
                }
                NearbyRows(nearby: nearby, action: "Open") { card in
                    guard case .nearby(let host) = card.kind else { return }
                    done()
                    session.selectDiscovered(host)
                    session.visitOnce()
                }
            }
            Section {
                TextField("Remote address", text: $address)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .accessibilityIdentifier("hostAddress")
                LabeledContent("Port") {
                    TextField("Port", text: $port)
                        .multilineTextAlignment(.trailing)
                        .keyboardType(.numberPad)
                        .accessibilityIdentifier("hostPort")
                }
            } footer: {
                if !(1...65535).contains(Int(port) ?? 0) {
                    Text("Enter a port between 1 and 65535.").foregroundStyle(.red)
                }
            }
            if once {
                Button("Open", systemImage: "play.fill") { open { session.visitOnce() } }
                    .accessibilityIdentifier("visitOnceButton")
                    .disabled(target == nil)
            } else {
                Section {
                    SecureField("Long code from an older host", text: $code)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("pairingCode")
                }
                Section {
                    Button("Pair with this host", systemImage: "person.badge.key") { open { session.pair() } }
                        .accessibilityIdentifier("pairDeviceButton")
                    Button("Connect", systemImage: "play.fill") { open { session.connect() } }
                        .accessibilityIdentifier("addressConnectButton")
                } footer: {
                    Text("Pair the first time you open a device. If you’ve paired before, choose Connect.")
                }
                .disabled(target == nil)
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .tint(Color.oynaAccent)
        .navigationTitle(once ? "Help someone once" : "Open by address")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func open(_ start: () -> Void) {
        guard let target else { return }
        session.newHost()
        session.settings = target
        session.pairingCode = code.trimmingCharacters(in: .whitespacesAndNewlines)
        done()
        start()
    }
}
