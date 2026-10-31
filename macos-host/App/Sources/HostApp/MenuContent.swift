import SwiftUI

struct MenuContent: View {
    @ObservedObject var model: HostModel
    @ObservedObject var delegate: AppDelegate

    var body: some View {
        Text(model.status.label)
        Text(model.permissionsSummary)

        Divider()

        if !model.screenRecordingGranted {
            Button("Grant Screen Recording…") { model.openScreenRecordingSettings() }
        }
        if !model.accessibilityGranted {
            Button("Grant Accessibility…") { model.openAccessibilitySettings() }
        }

        if model.isRunning {
            Button("Stop Host") { model.stop() }
            Text("Port \(model.port)")
        } else {
            HStack {
                TextField("Port", text: $model.port)
                    .frame(width: 70)
                Button("Start Host") { model.start() }
            }
        }

        Divider()

        Toggle("Start when I sign in", isOn: Binding(
            get: { delegate.loginItem.enabled },
            set: { delegate.loginItem.setEnabled($0) }
        ))
        Button("Setup…") { delegate.showOnboarding() }
        Button("Open Identity Folder") {
            NSWorkspace.shared.activateFileViewerSelecting([HostIdentity.defaultDeviceDirectory()])
        }

        Divider()

        Button("Quit Oyna Host") { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }
}
