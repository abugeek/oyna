import SwiftUI

/// Small floating panel shown while someone is watching: who it is, whether
/// they can control, and Pause/Stop.
///
/// A panel rather than a window so it floats above whatever is being shared,
/// stays out of the app switcher, and cannot take focus away from the person's
/// work. It never steals keyboard focus: everything in it is a button.
struct SessionBannerContent: View {
    let viewers: [ViewerSession]
    let isPaused: Bool
    let onPause: () -> Void
    let onStop: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: isPaused ? "pause.circle.fill" : "eye.fill")
                .foregroundStyle(isPaused ? Color.orange : Color.oynaAccent)

            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.callout.weight(.medium))
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Spacer(minLength: 8)

            Button(isPaused ? L("banner.resume", "Resume") : L("banner.pause", "Pause"), action: onPause)
            Button(L("banner.stop", "Stop"), action: onStop)
                .tint(.red)
                .keyboardShortcut(".")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(width: 420)
        // One element for the whole banner: VoiceOver reads the state as a
        // sentence and then the two buttons, instead of three loose fragments.
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
        .accessibilityValue(subtitle)
    }

    private var title: String {
        if isPaused { return L("banner.paused_title", "Sharing paused") }
        if viewers.count == 1 {
            return LF("banner.viewer_one", "%@ is watching", viewers[0].displayName)
        }
        return LF("banner.viewers_many", "%d viewers are watching", viewers.count)
    }

    private var subtitle: String {
        if isPaused { return L("banner.paused_subtitle", "Viewers keep the last frame until you resume") }
        let control = viewers.contains(where: \.canControl)
        return control
            ? L("banner.subtitle_control", "This Mac's screen and input are shared")
            : L("banner.subtitle_view_only", "Screen only; input is not shared")
    }
}

/// Owns the panel's lifetime so the banner appears on the first viewer and
/// disappears with the last one.
@MainActor
final class SessionBanner {
    private var panel: NSPanel?

    func update(viewers: [ViewerSession], isPaused: Bool, onPause: @escaping () -> Void, onStop: @escaping () -> Void) {
        guard !viewers.isEmpty else {
            hide()
            return
        }
        let content = SessionBannerContent(viewers: viewers,
                                           isPaused: isPaused,
                                           onPause: onPause,
                                           onStop: onStop)
        if let panel {
            panel.contentViewController = NSHostingController(rootView: content)
            return
        }
        let panel = NSPanel(contentViewController: NSHostingController(rootView: content))
        panel.styleMask = [.titled, .fullSizeContentView, .nonactivatingPanel]
        panel.titleVisibility = .hidden
        panel.titlebarAppearsTransparent = true
        panel.isMovableByWindowBackground = true
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.isReleasedWhenClosed = false
        panel.hidesOnDeactivate = false
        self.panel = panel
        position(panel)
        panel.orderFrontRegardless()
    }

    func hide() {
        panel?.orderOut(nil)
        panel = nil
    }

    /// Top-centre of the active screen, clear of the menu bar.
    private func position(_ panel: NSPanel) {
        guard let screen = NSScreen.main else { return }
        let frame = screen.visibleFrame
        let size = panel.frame.size
        let origin = NSPoint(x: frame.midX - size.width / 2,
                             y: frame.maxY - size.height - 12)
        panel.setFrameOrigin(origin)
    }
}
