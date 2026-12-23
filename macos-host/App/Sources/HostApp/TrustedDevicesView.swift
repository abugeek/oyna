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
