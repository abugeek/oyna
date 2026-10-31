import SwiftUI

/// The device list that leads the home screen: the most recently used device
/// as a large card with its own Connect button, the other saved devices below
/// it, then nearby devices.
struct HostLibraryView: View {
    let session: ClientSession
    @Binding var showsAddress: Bool

    var body: some View {
        if let lead = session.library.hosts.first {
            Section {
                LeadDeviceCard(session: session, host: lead)
            }
            let others = session.library.hosts.dropFirst()
            if !others.isEmpty {
                Section {
                    ForEach(others) { host in
                        Button(action: { connect(to: host) }) {
                            DeviceRow(name: host.name, detail: "Remembered")
                        }
                        .swipeActions {
                            Button("Forget", role: .destructive) { session.forgetHost(host) }
                        }
                    }
                }
            }
        }
        Section("Nearby devices") {
            ForEach(session.discovery.hosts) { host in
                // A nearby host may still need its pairing code, so selecting it
                // opens the address form with the host filled in.
                Button(action: {
                    session.selectDiscovered(host)
                    showsAddress = true
                }) {
                    DeviceRow(name: host.name, detail: "Found nearby")
                }
            }
            if session.discovery.hosts.isEmpty {
                Text(session.discovery.status.isEmpty ? "Looking for nearby hosts…" : session.discovery.status)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func connect(to host: SavedHost) {
        session.selectHost(host)
        session.connect()
    }
}

private struct LeadDeviceCard: View {
    let session: ClientSession
    let host: SavedHost

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Image(systemName: "desktopcomputer")
                .font(.system(size: 72, weight: .light))
                .foregroundStyle(Color.oynaAccent)
                .frame(maxWidth: .infinity, minHeight: 150)
                .background(Color.oynaAccent.opacity(0.08), in: .rect(cornerRadius: 14))
                .accessibilityHidden(true)
            Text(host.name)
                .font(.title2.bold())
                .padding(.top, 16)
            Text("Remembered")
                .foregroundStyle(.secondary)
            Button(action: {
                session.selectHost(host)
                session.connect()
            }) {
                Text("Connect").frame(maxWidth: .infinity, minHeight: 34)
            }
            .buttonStyle(.borderedProminent)
            .buttonBorderShape(.capsule)
            .controlSize(.large)
            .tint(.oynaAccent)
            .disabled(session.isConnecting)
            .accessibilityIdentifier("connectButton")
            .padding(.top, 18)
            if session.isConnecting {
                ProgressView(session.status).padding(.top, 12)
            }
            if !session.notice.isEmpty {
                Text(session.notice).foregroundStyle(.secondary).padding(.top, 12)
            }
        }
        .padding(.vertical, 12)
        .contextMenu {
            Button("Forget", systemImage: "trash", role: .destructive) { session.forgetHost(host) }
        }
    }
}

private struct DeviceRow: View {
    let name: String
    let detail: String

    var body: some View {
        Label {
            VStack(alignment: .leading, spacing: 4) {
                Text(name).foregroundStyle(.primary)
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
        } icon: {
            Image(systemName: "desktopcomputer").foregroundStyle(Color.oynaAccent)
        }
        .frame(minHeight: 44)
    }
}
