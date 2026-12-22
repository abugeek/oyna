import AppKit
import CoreGraphics
import OynaStreamCore
import SwiftUI

/// A small strip that sits directly under the System Settings window while a
/// Privacy list is open and Oyna is not granted yet. It carries Oyna's own icon,
/// which can be dragged up into the list, so nobody has to press + and search
/// the Applications folder.
///
/// macOS does not always add an app to Screen Recording or Accessibility by
/// itself (checked on macOS 27.2 with a bare test app too), and Apple offers no
/// API to add one. The strip follows the Settings window, and hides itself when
/// the permission is granted, when Settings closes, or after a few minutes.
@MainActor
final class SettingsDragHelper {
    static let shared = SettingsDragHelper()

    private var panel: NSPanel?
    private var timer: Timer?
    private var activationObserver: NSObjectProtocol?
    private var isDone: () -> Bool = { true }
    private var startedAt = Date()
    private var settingsSeen = false
    private var title = ""

    /// Starts watching. The strip appears as soon as a System Settings window
    /// exists, so it also covers the person pressing "Open System Settings" in
    /// the macOS question box. `isDone` says when the grant is in place.
    func start(title: String, isDone: @escaping () -> Bool) {
        stop()
        self.title = title
        self.isDone = isDone
        startedAt = Date()
        settingsSeen = false
        // A floating panel can otherwise intercept clicks in another app
        // even when System Settings is completely covered.
        activationObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        let timer = Timer(timeInterval: 0.25, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    func stop() {
        if let activationObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(activationObserver)
            self.activationObserver = nil
        }
        timer?.invalidate()
        timer = nil
        panel?.orderOut(nil)
        panel = nil
        isDone = { true }
    }

    private func tick() {
        guard timer != nil else { return }
        if Date().timeIntervalSince(startedAt) > 600 {
            stop()
            return
        }
        guard let app = NSWorkspace.shared.frontmostApplication,
              app.bundleIdentifier == "com.apple.systempreferences" else {
            if settingsSeen { stop() }
            return
        }
        if isDone() {
            stop()
            return
        }
        guard let frame = settingsFrame(pid: app.processIdentifier) else {
            panel?.orderOut(nil)
            // Settings was open and is now closed: the person gave up or finished.
            if settingsSeen { stop() }
            return
        }
        settingsSeen = true
        let panel = self.panel ?? makePanel()
        self.panel = panel
        let height: CGFloat = 84
        // CoreGraphics counts from the top-left of the main display, AppKit
        // from the bottom-left.
        let screenHeight = NSScreen.screens.first?.frame.height ?? 0
        let origin = NSPoint(x: frame.minX, y: screenHeight - frame.maxY - height + 6)
        let target = NSRect(x: origin.x, y: origin.y, width: frame.width, height: height)
        if panel.frame != target { panel.setFrame(target, display: true) }
        if !panel.isVisible { panel.orderFrontRegardless() }
    }

    /// The frontmost System Settings window, in CoreGraphics coordinates.
    private func settingsFrame(pid: pid_t) -> CGRect? {
        let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        var best: CGRect?
        for window in windows {
            guard window[kCGWindowOwnerPID as String] as? pid_t == pid,
                  window[kCGWindowLayer as String] as? Int == 0,
                  let raw = window[kCGWindowBounds as String] as? [String: Double],
                  let width = raw["Width"], let height = raw["Height"],
                  let x = raw["X"], let y = raw["Y"], width > 300, height > 300
            else { continue }
            if best == nil { best = CGRect(x: x, y: y, width: width, height: height) }
        }
        return best
    }

    private func makePanel() -> NSPanel {
        let panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 84),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.level = .floating
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
        panel.hidesOnDeactivate = false
        panel.contentView = NSHostingView(rootView: DragStrip(title: title))
        return panel
    }
}

private struct DragStrip: View {
    let title: String

    var body: some View {
        HStack(spacing: 14) {
            Image(nsImage: NSWorkspace.shared.icon(forFile: Bundle.main.bundlePath))
                .resizable()
                .frame(width: 48, height: 48)
                .onDrag { NSItemProvider(object: Bundle.main.bundleURL as NSURL) }
                .help(L("drag.help", "Drag Oyna up into the list"))
                .accessibilityLabel(L("drag.icon_label", "Oyna app icon. Drag it into the list above."))
            VStack(alignment: .leading, spacing: 2) {
                Text(String(format: L("drag.title", "Drag Oyna up into “%@”"), title))
                    .font(.headline)
                Text(L("drag.body", "Then switch it on. This bar goes away by itself."))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Image(systemName: "arrow.up")
                .font(OynaFont.title2)
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
        }
        .padding(.horizontal, 18)
        .padding(.top, 14)
        .padding(.bottom, 8)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
        .padding(.top, 6)
    }
}
