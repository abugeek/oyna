import AppKit
import OynaHostKit
import SwiftUI

/// The menu-bar popover (§6 "Tray / menu bar"): this Mac's sharing state with
/// one switch, who is watching with Pause and Stop, your devices one click
/// away, and Settings. Developer items appear only with Option held (N6).
struct MenuContent: View {
    @ObservedObject var model: HostModel
    @ObservedObject var delegate: AppDelegate
    @ObservedObject var devices: ViewerModel
    @State private var showsDetails = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            header
            if !model.viewers.isEmpty { watchingCard }
            if delegate.probe.role.needsHostPermissions && model.needsPermissions { permissionsRow }
            devicesSection
            Divider()
            footer
        }
        .padding(14)
        .frame(width: 320)
        .onAppear {
            showsDetails = DeveloperMode.showsDetails
            model.refreshPermissions()
            devices.startWatching()
        }
        .onDisappear { devices.stopWatching() }
    }

    private var header: some View {
        HStack(spacing: 10) {
            OynaMark(size: 26)
            VStack(alignment: .leading, spacing: 1) {
                Text(L("this_mac.share", "Share this Mac"))
                    .font(.headline)
                Text(model.sharingLine)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            Spacer()
            Toggle("", isOn: Binding(get: { model.isRunning }, set: { $0 ? model.start() : model.stop() }))
                .toggleStyle(.switch)
                .tint(.oynaAccent)
                .labelsHidden()
                .disabled(model.needsPermissions && !model.isRunning)
                .accessibilityLabel(L("this_mac.share", "Share this Mac"))
        }
    }

    @ViewBuilder
    private var watchingCard: some View {
        HStack(spacing: 10) {
            Image(systemName: model.isPaused ? "pause.circle.fill" : "eye.fill")
                .foregroundStyle(model.isPaused ? Color.orange : Color.oynaAccent)
            Text(model.isPaused ? L("banner.paused_title", "Sharing paused") : model.viewerSummary)
                .font(.callout.weight(.medium))
                .lineLimit(1)
            Spacer()
            Button(model.isPaused ? L("banner.resume", "Resume") : L("banner.pause", "Pause")) {
                model.togglePause()
            }
            .controlSize(.small)
            Button(L("banner.stop", "Stop")) { model.stop() }
                .controlSize(.small)
                .tint(.red)
        }
        .padding(10)
        .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .accessibilityElement(children: .contain)
        if model.viewers.contains(where: \.canSendFiles) {
            sendFilesRow
        }
    }

    /// Files from this Mac to the device that is watching (one of My Devices).
    private var sendFilesRow: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button {
                model.pickAndSendFiles()
            } label: {
                Label(L("send_files.button", "Send Files…"), systemImage: "paperplane")
            }
            .controlSize(.small)
            if let line = model.sendFilesLine {
                Text(line)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                    .accessibilityAddTraits(.updatesFrequently)
            }
        }
    }

    private var permissionsRow: some View {
        Button {
            delegate.showOnboarding(startAt: .permissions)
        } label: {
            HStack {
                Image(systemName: "hand.raised.fill").foregroundStyle(.orange)
                Text(L("menu.needs_permission", "Sharing needs your permission"))
                Spacer()
                Image(systemName: "chevron.right").foregroundStyle(.tertiary)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .font(.callout)
    }

    @ViewBuilder
    private var devicesSection: some View {
        let mine = devices.cards.filter(\.isMine)
        let saved = devices.cards.filter(\.isSaved)
        let listed = Array((mine + saved).prefix(4))
        VStack(alignment: .leading, spacing: 4) {
            Text(mine.isEmpty && !saved.isEmpty
                 ? L("devices.section_saved", "Saved")
                 : L("devices.section_mine", "My Devices"))
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            if listed.isEmpty {
                Text(L("menu.no_devices", "Devices you add appear here."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 4)
            }
            ForEach(listed) { card in
                Button {
                    devices.activate(card)
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: "desktopcomputer")
                            .frame(width: 22)
                            .foregroundStyle(card.isNearby ? Color.oynaAccent : .secondary)
                        VStack(alignment: .leading, spacing: 0) {
                            Text(card.displayName).lineLimit(1)
                            Text(card.statusLine)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                        Spacer()
                        if card.phase == .connecting || card.phase == .pairing {
                            ProgressView().controlSize(.small)
                        }
                    }
                    .padding(.vertical, 4)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(card.displayName)
                .accessibilityValue(card.statusLine)
            }
            Button(L("menu.open_oyna", "All Devices…")) { delegate.showDevices() }
                .buttonStyle(.link)
                .padding(.top, 2)
        }
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 6) {
            if devices.session != nil {
                menuRow(L("menu.send_files", "Send Files…"), "doc.badge.arrow.up") { delegate.sendFilesToViewer() }
            }
            menuRow(L("menu.recent_sessions", "Recent Sessions…"), "clock.arrow.circlepath") {
                SessionHistoryWindowController.shared.show()
            }
            menuRow(L("menu.settings", "Settings…"), "gearshape") { delegate.showSettings() }
            if showsDetails {
                Divider()
                Text(LF("menu.port_value", "Port %@", model.port))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                menuRow(L("menu.open_identity_folder", "Open Identity Folder"), "folder") {
                    NSWorkspace.shared.activateFileViewerSelecting([HostIdentity.defaultDeviceDirectory()])
                }
                menuRow(L("menu.copy_diagnostics", "Copy Diagnostics"), "doc.on.doc") { delegate.copyDiagnostics() }
            }
            menuRow(L("menu.quit", "Quit Oyna"), "power") { NSApplication.shared.terminate(nil) }
                .keyboardShortcut("q")
        }
    }

    private func menuRow(_ title: String, _ symbol: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(title, systemImage: symbol)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// The menu-bar icon: the Twin Shutters mark, as a template image while idle
/// and inside a colored badge (Firuza while active, orange while paused) when
/// someone is watching, without covering desktop space with a floating banner.
enum MenuBarIcon {
    @MainActor
    static func image(watched: Bool, paused: Bool, sharing: Bool = true) -> NSImage {
        let content: AnyView
        if watched {
            let badgeColor: Color = paused ? .orange : .oynaAccent
            content = AnyView(
                ZStack {
                    RoundedRectangle(cornerRadius: 4.5, style: .continuous)
                        .fill(badgeColor)
                    OynaMarkShape()
                        .fill(.white)
                        .frame(width: 12, height: 12)
                }
                .frame(width: 22, height: 18)
            )
        } else {
            content = AnyView(
                OynaMarkShape()
                    .fill(.black)
                    .opacity(sharing ? 1 : 0.38)
                    .frame(width: 18, height: 18)
            )
        }
        let renderer = ImageRenderer(content: content)
        renderer.scale = NSScreen.main?.backingScaleFactor ?? 2
        let image = renderer.nsImage ?? NSImage(systemSymbolName: "rectangle.split.2x1", accessibilityDescription: nil)
            ?? NSImage()
        image.isTemplate = !watched
        return image
    }
}
