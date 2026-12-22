import OynaStreamCore
import SwiftUI

/// Banner shown when one or more My Devices have not been seen for 90 days.
struct StaleDevicesBanner: View {
    let devices: [TrustedDevice]
    let onKeep: () -> Void
    let onRemove: () -> Void

    private var namesList: String {
        devices.map(\.displayName).joined(separator: ", ")
    }

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "clock.badge.exclamationmark")
                .font(.title3)
                .foregroundStyle(.orange)
            Text(LF("devices.stale_banner", "Not seen in 90 days: %@. Still yours?", namesList))
                .font(.callout)
                .fixedSize(horizontal: false, vertical: true)
            Spacer()
            Button(L("devices.stale_keep", "Keep"), action: onKeep)
                .oynaGlassButton()
            Button(L("devices.remove", "Remove"), role: .destructive, action: onRemove)
                .oynaGlassButton()
        }
        .padding(12)
        .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// Local-only nickname editor ("Rename on this device only").
struct NicknameEditSheet: View {
    let deviceName: String
    @State var nickname: String
    let onSave: (String?) -> Void
    let onCancel: () -> Void

    init(device: TrustedDevice, onSave: @escaping (String?) -> Void, onCancel: @escaping () -> Void) {
        self.deviceName = device.name
        self._nickname = State(initialValue: device.nickname ?? "")
        self.onSave = onSave
        self.onCancel = onCancel
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(L("devices.rename_title", "Rename on this device only"))
                .font(.headline)
            Text(LF("devices.rename_subtitle", "Original name: %@", deviceName))
                .font(.callout)
                .foregroundStyle(.secondary)
            TextField(L("devices.rename_placeholder", "Nickname (leave blank to use original)"), text: $nickname)
                .textFieldStyle(.roundedBorder)
            HStack {
                if !nickname.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Button(L("devices.rename_reset", "Use Original")) {
                        onSave(nil)
                    }
                }
                Spacer()
                Button(L("devices.cancel", "Cancel"), action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button(L("devices.save", "Save")) {
                    let trimmed = nickname.trimmingCharacters(in: .whitespacesAndNewlines)
                    onSave(trimmed.isEmpty ? nil : trimmed)
                }
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 380)
    }
}

/// My Devices and Saved devices management window (task 27).
struct TrustedDevicesView: View {
    let directory: URL

    @State private var myDevices: [TrustedDevice] = []
    @State private var savedDevices: [TrustedDevice] = []
    @State private var staleDevices: [TrustedDevice] = []
    @State private var problem: String?
    @State private var pendingRemove: TrustedDevice?
    @State private var editingNickname: TrustedDevice?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(L("devices_manage.title", "My Devices & Saved"), systemImage: "rectangle.on.rectangle")
                .font(OynaFont.title2)
            Text(L("devices_manage.subtitle", "My Devices belong to you and share features across your group. Saved devices connect one-to-one."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            if let problem {
                Text(problem)
                    .font(.callout)
                    .foregroundStyle(Color.red)
            }

            if !staleDevices.isEmpty {
                StaleDevicesBanner(
                    devices: staleDevices,
                    onKeep: {
                        TrustedDeviceStore.keepStaleDevices(staleDevices)
                        load()
                    },
                    onRemove: {
                        for device in staleDevices {
                            try? TrustedDeviceStore.revoke(device, at: directory)
                        }
                        load()
                    }
                )
            }

            if myDevices.isEmpty && savedDevices.isEmpty {
                VStack(spacing: 14) {
                    OynaMark(size: 52)
                    Text(L("devices_manage.empty", "No devices yet. Use “Add a device…” or click a nearby device to pair."))
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 340)
                    Button {
                        DevicesWindowController.shared.model.place = .devices
                        DevicesWindowController.shared.show()
                    } label: {
                        Label(L("devices.title", "Devices"), systemImage: "rectangle.on.rectangle")
                    }
                    .oynaProminentButton()
                    .controlSize(.large)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                List {
                    if !myDevices.isEmpty {
                        Section(L("devices.section_mine", "My Devices")) {
                            ForEach(myDevices) { device in
                                myDeviceRow(device)
                            }
                        }
                    }
                    if !savedDevices.isEmpty {
                        Section(L("devices.section_saved", "Saved")) {
                            ForEach(savedDevices) { device in
                                savedDeviceRow(device)
                            }
                        }
                    }
                }
                .frame(minHeight: 240)
            }

            HStack {
                Spacer()
                Button(L("devices_manage.refresh", "Refresh")) { load() }
            }
        }
        .padding(20)
        .frame(width: 560, height: 480)
        .onAppear { load() }
        .sheet(item: $editingNickname) { device in
            NicknameEditSheet(device: device) { newNickname in
                setNickname(device, nickname: newNickname)
                editingNickname = nil
            } onCancel: {
                editingNickname = nil
            }
        }
        .confirmationDialog(
            Text(LF("devices.remove_title",
                    "Remove %@?",
                    pendingRemove?.displayName ?? L("devices.this_device", "this device"))),
            isPresented: Binding(get: { pendingRemove != nil },
                                 set: { if !$0 { pendingRemove = nil } })) {
            Button(L("devices.remove", "Remove"), role: .destructive) {
                if let device = pendingRemove { remove(device) }
            }
            Button(L("devices.cancel", "Cancel"), role: .cancel) { pendingRemove = nil }
        } message: {
            if pendingRemove?.tier == .mine {
                Text(L("devices.remove_mine_message", "Removes it from all your devices."))
            } else {
                Text(L("devices.remove_saved_message", "It will have to pair again before it can see this Mac."))
            }
        }
    }

    private func myDeviceRow(_ device: TrustedDevice) -> some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 2) {
                Text(device.displayName).font(.body.weight(.medium))
                if device.nickname != nil {
                    Text(device.name).font(.caption2).foregroundStyle(.tertiary)
                }
                Text("\(device.platform) · \(device.accessLabel) · \(device.originLabel)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button(L("devices.rename", "Rename…")) { editingNickname = device }
            Button(L("devices.remove", "Remove"), role: .destructive) { pendingRemove = device }
        }
        .padding(.vertical, 4)
    }

    private func savedDeviceRow(_ device: TrustedDevice) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.displayName).font(.body.weight(.medium))
                    if device.nickname != nil {
                        Text(device.name).font(.caption2).foregroundStyle(.tertiary)
                    }
                    Text("\(device.platform) · \(device.accessLabel)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button(L("devices.rename", "Rename…")) { editingNickname = device }
                Button(L("devices.remove", "Remove"), role: .destructive) { pendingRemove = device }
            }
            HStack(spacing: 16) {
                Toggle(L("devices.ask_each_time", "Ask me each time"), isOn: Binding(
                    get: { device.askEachTime },
                    set: { setAskEachTime(device, ask: $0) }
                ))
                Toggle(L("devices.clipboard", "Clipboard"), isOn: Binding(
                    get: { device.canClipboard },
                    set: { setClipboard(device, allowed: $0) }
                ))
                Toggle(L("devices.files", "Files"), isOn: Binding(
                    get: { device.canFiles },
                    set: { setFiles(device, allowed: $0) }
                ))
                Spacer(minLength: 8)
                Button(L("devices.make_mine", "Make it my device")) { promote(device) }
            }
            .toggleStyle(.switch)
            .controlSize(.small)
        }
        .padding(.vertical, 4)
    }

    private func load() {
        do {
            let snapshot = try TrustedDeviceStore.snapshot(at: directory)
            myDevices = snapshot.mine
            savedDevices = snapshot.saved
            staleDevices = snapshot.stale
            problem = nil
        } catch let failure {
            myDevices = []
            savedDevices = []
            staleDevices = []
            problem = "\(failure)"
        }
    }

    private func promote(_ device: TrustedDevice) {
        do {
            try TrustedDeviceStore.promoteToMine(device.publicKey, at: directory)
            problem = nil
        } catch {
            problem = "\(error)"
        }
        load()
    }

    private func setAskEachTime(_ device: TrustedDevice, ask: Bool) {
        do {
            try TrustedDeviceStore.setAskEachTime(device.publicKey, ask: ask, at: directory)
            problem = nil
        } catch {
            problem = "\(error)"
        }
        load()
    }

    private func setClipboard(_ device: TrustedDevice, allowed: Bool) {
        do {
            try TrustedDeviceStore.setPermissions(
                device.publicKey,
                view: device.canView,
                control: device.canControl,
                clipboard: allowed,
                files: device.canFiles,
                at: directory
            )
            problem = nil
        } catch {
            problem = "\(error)"
        }
        load()
    }

    private func setFiles(_ device: TrustedDevice, allowed: Bool) {
        do {
            try TrustedDeviceStore.setPermissions(
                device.publicKey,
                view: device.canView,
                control: device.canControl,
                clipboard: device.canClipboard,
                files: allowed,
                at: directory
            )
            problem = nil
        } catch {
            problem = "\(error)"
        }
        load()
    }

    private func setNickname(_ device: TrustedDevice, nickname: String?) {
        do {
            try TrustedDeviceStore.setNickname(device.publicKey, nickname: nickname, at: directory)
            problem = nil
        } catch {
            problem = "\(error)"
        }
        load()
    }

    private func remove(_ device: TrustedDevice) {
        do {
            try TrustedDeviceStore.revoke(device, at: directory)
            problem = nil
        } catch let failure {
            problem = LF("errors.could_not_remove",
                         "Could not remove %@: %@",
                         device.displayName,
                         String(describing: failure))
        }
        pendingRemove = nil
        load()
    }
}
