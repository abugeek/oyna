import SwiftUI

/// The trusted-device group with Revoke, so a device that should no longer see
/// this Mac can be removed without a terminal.
struct TrustedDevicesView: View {
    let directory: URL

    @State private var devices: [TrustedDevice] = []
    @State private var problem: String?
    @State private var pendingRevoke: TrustedDevice?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L("trusted.title", "Trusted devices"))
                .font(.title3.bold())
            Text(L("trusted.subtitle", "These devices can view this Mac without asking again."))
                .foregroundStyle(.secondary)

            if let problem {
                Text(problem)
                    .font(.callout)
                    .foregroundStyle(Color.red)
            }

            if devices.isEmpty {
                Text(L("trusted.empty", "No devices yet. Use “Pair a Device…” to add one."))
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 8)
            } else {
                List(devices) { device in
                    HStack(alignment: .firstTextBaseline) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(device.name).font(.body.weight(.medium))
                            Text("\(device.platform) · \(device.accessLabel) · \(device.originLabel)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button(L("trusted.revoke", "Revoke")) { pendingRevoke = device }
                    }
                    .padding(.vertical, 2)
                }
                .frame(minHeight: 180)
            }

            HStack {
                Spacer()
                Button(L("trusted.refresh", "Refresh")) { load() }
            }
        }
        .padding(20)
        .frame(width: 460, height: 360)
        .onAppear { load() }
        .confirmationDialog(
            Text(LF("trusted.revoke_title",
                    "Revoke %@?",
                    pendingRevoke?.name ?? L("trusted.this_device", "this device"))),
            isPresented: Binding(get: { pendingRevoke != nil },
                                 set: { if !$0 { pendingRevoke = nil } })) {
            Button(L("trusted.revoke", "Revoke"), role: .destructive) {
                if let device = pendingRevoke { revoke(device) }
            }
            Button(L("trusted.cancel", "Cancel"), role: .cancel) { pendingRevoke = nil }
        } message: {
            Text(L("trusted.revoke_message", "It will have to pair again before it can see this Mac."))
        }
    }

    private func load() {
        do {
            devices = try TrustedDeviceStore.list(at: directory)
            problem = nil
        } catch let failure {
            devices = []
            problem = "\(failure)"
        }
    }

    private func revoke(_ device: TrustedDevice) {
        do {
            try TrustedDeviceStore.revoke(device, at: directory)
            problem = nil
        } catch let failure {
            problem = LF("errors.could_not_revoke",
                         "Could not revoke %@: %@",
                         device.name,
                         String(describing: failure))
        }
        pendingRevoke = nil
        load()
    }
}
