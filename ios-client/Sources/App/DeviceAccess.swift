import OynaStreamCore
import SwiftUI

/// One paired device: its name here, what it may use, and Remove. Reached from
/// a card's options and from the lists on This iPhone / This iPad.
struct DeviceAccessView: View {
    let session: ClientSession
    let key: Data
    @Environment(\.dismiss) private var dismiss
    @State private var device: TrustedDevice?
    @State private var universal = false
    @State private var nickname = ""
    @State private var error: String?
    @State private var confirmsRemove = false

    var body: some View {
        Form {
            if let error {
                Text(error).foregroundStyle(.red).font(.subheadline)
            }
            if let device {
                Section {
                    HStack {
                        TextField(device.name, text: $nickname)
                            .submitLabel(.done)
                            .onSubmit(saveName)
                        Button("Save", action: saveName)
                            .disabled(nickname.trimmingCharacters(in: .whitespacesAndNewlines) == (device.nickname ?? ""))
                    }
                } header: {
                    Text("Rename on this device")
                } footer: {
                    Text("Only this device shows this nickname.")
                }
                if device.kind == .personal {
                    Section {
                        Toggle("Universal clipboard", isOn: Binding(
                            get: { universal },
                            set: { on in change("That setting couldn't be saved. Try again.") {
                                try PhoneDrop.center.setUniversalClipboard(key, on: on)
                                PhoneDrop.clipboard.refresh()
                            } }
                        ))
                    } footer: {
                        Text("Copy text there, then choose Paste from on its card here. This device can receive text only. Oyna can't tell which copies are private here. Receiving must be on.")
                    }
                } else {
                    Section("Access") {
                        Toggle("Ask me each time", isOn: Binding(
                            get: { device.askEachTime },
                            set: { ask in change("That setting couldn't be saved. Try again.") {
                                try CoreDevice.shared.setAskEachTime(key, ask: ask)
                            } }
                        ))
                        Toggle("Clipboard", isOn: permission(\.clipboard))
                        Toggle("Files", isOn: permission(\.files))
                    }
                    Section {
                        Button("Make it my device", action: makeMine)
                    } footer: {
                        Text("Saved devices are remembered one-to-one and never join My Devices automatically.")
                    }
                }
                Section {
                    Button("Remove", role: .destructive) { confirmsRemove = true }
                }
            }
        }
        .tint(Color.oynaAccent)
        .navigationTitle(device?.displayName ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: session.deviceRefreshToken, initial: true) {
            load()
            nickname = device?.nickname ?? ""
        }
        .confirmationDialog("Remove \(device?.displayName ?? "")?", isPresented: $confirmsRemove, titleVisibility: .visible) {
            Button("Remove", role: .destructive, action: remove)
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(device?.kind == .personal ? "Removes it from all your devices" : "You'll need to add it again to open it.")
        }
    }

    private func load() {
        device = try? CoreDevice.shared.core.trustedDevices().first { $0.publicKey == key }
        universal = device?.kind == .personal && (try? PhoneDrop.center.universalClipboard(key)) == true
    }

    private func change(_ failure: String.LocalizationValue, _ work: () throws -> Void) {
        do {
            try work()
            error = nil
        } catch {
            self.error = String(localized: failure)
        }
        load()
    }

    private func permission(_ item: WritableKeyPath<Permissions, Bool>) -> Binding<Bool> {
        Binding(get: { device?.permissions[keyPath: item] ?? false }, set: { on in
            guard var updated = device?.permissions else { return }
            updated[keyPath: item] = on
            change("Permissions couldn't be updated. Try again.") {
                try CoreDevice.shared.setPermissions(key, permissions: updated)
            }
        })
    }

    private func saveName() {
        change("That nickname couldn't be saved. Try again.") { try session.rename(key, to: nickname) }
    }

    private func makeMine() {
        Task {
            do {
                _ = try await Task.detached { [key] in try CoreDevice.shared.promoteToMine(key) }.value
                error = nil
                session.refreshDeviceState()
            } catch {
                self.error = String(localized: "That device couldn't be added to My Devices. Try again.")
            }
        }
    }

    private func remove() {
        guard let device else { return }
        Task {
            do {
                try await session.removeDevice(device)
                dismiss()
            } catch {
                self.error = String(localized: "That device couldn't be removed. Try again.")
            }
        }
    }
}
