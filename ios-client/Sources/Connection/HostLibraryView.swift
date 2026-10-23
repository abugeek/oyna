import SwiftUI

struct HostLibraryView: View {
    let session: ClientSession

    var body: some View {
        if !session.library.hosts.isEmpty {
            Section("Saved hosts") {
                Button("Add host", systemImage: "plus", action: session.newHost)
                ForEach(session.library.hosts) { host in
                    Button(action: { session.selectHost(host) }) {
                        Label(host.name, systemImage: host.settings.paired ? "lock.shield" : "desktopcomputer")
                    }
                    .swipeActions {
                        Button("Forget", role: .destructive) { session.forgetHost(host) }
                    }
                }
            }
        }
        Section("Nearby hosts") {
            ForEach(session.discovery.hosts) { host in
                Button(action: { session.selectDiscovered(host) }) {
                    Label(host.name, systemImage: host.paired ? "lock.shield" : "desktopcomputer")
                }
            }
            if session.discovery.hosts.isEmpty {
                Text(session.discovery.status.isEmpty ? "Looking for nearby hosts…" : session.discovery.status)
                    .foregroundStyle(.secondary)
            }
        }
    }
}
