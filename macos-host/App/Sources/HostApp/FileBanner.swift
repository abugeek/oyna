import SwiftUI
import AppKit

/// Floating "Received files" notice for a file drop.
///
/// A non-activating panel, like the viewer banner: it floats over the shared
/// screen, never takes focus, and goes away by itself. The only action is
/// showing the files in Finder; nothing is opened or executed.
struct FileBannerContent: View {
    /// Wide enough for a full IPv4 peer plus both buttons; a measured panel
    /// was laid out before SwiftUI sized its content and hung off the screen.
    static let size = NSSize(width: 560, height: 64)

    let peer: String
    let saved: UInt16
    let onShow: () -> Void
    let onDismiss: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "arrow.down.doc.fill")
                .foregroundStyle(Color.accentColor)

            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                Text(L("files_banner.saved_in", "Saved in Downloads/Oyna"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Spacer(minLength: 8)

            Button(L("files_banner.show_in_finder", "Show in Finder"), action: onShow)
            Button(L("files_banner.dismiss", "Dismiss"), action: onDismiss)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(width: Self.size.width, height: Self.size.height)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
        .accessibilityValue(L("files_banner.saved_in", "Saved in Downloads/Oyna"))
    }

    private var title: String {
        saved == 1
            ? LF("files_banner.title_one", "Received %d file from %@", Int(saved), peerLabel)
            : LF("files_banner.title_many", "Received %d files from %@", Int(saved), peerLabel)
    }

    /// `SocketAddr` is `ip:port`; the port adds nothing to a human notice.
    private var peerLabel: String {
        guard let colon = peer.lastIndex(of: ":"),
              peer[peer.startIndex..<colon].contains(".")
        else { return peer }
        return String(peer[peer.startIndex..<colon])
    }
}

/// Owns the panel, replaces its content on a second drop, and dismisses after
/// a short while so it cannot pile up.
@MainActor
final class FileBanner {
    static let shared = FileBanner()

    private var panel: NSPanel?
    private var dismissWork: DispatchWorkItem?

    func show(peer: String, saved: UInt16, onShow: @escaping () -> Void) {
        dismissWork?.cancel()
        // A fresh panel per drop: replacing the hosting controller on a reused
        // `NSPanel` left it ordered out, so only the first drop after launch
        // ever appeared.
        hide()

        let content = FileBannerContent(
            peer: peer,
            saved: saved,
            onShow: { [weak self] in
                onShow()
                self?.hide()
            },
            onDismiss: { [weak self] in self?.hide() }
        )

        let panel = NSPanel(contentViewController: NSHostingController(rootView: content))
        panel.styleMask = [.titled, .fullSizeContentView, .nonactivatingPanel]
        panel.titleVisibility = .hidden
        panel.titlebarAppearsTransparent = true
        panel.isMovableByWindowBackground = true
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.setContentSize(FileBannerContent.size)
        self.panel = panel

        if let screen = NSScreen.main {
            let frame = screen.visibleFrame
            // Use the settled window size: the title bar makes the window
            // taller than the content, and positioning from the content size
            // would leave it hanging off the screen edge.
            let size = panel.frame.size
            panel.setFrameOrigin(NSPoint(x: frame.maxX - size.width - 20,
                                         y: frame.maxY - size.height - 20))
        }
        panel.orderFrontRegardless()

        let work = DispatchWorkItem { [weak self] in self?.hide() }
        dismissWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 12, execute: work)
    }

    func hide() {
        dismissWork?.cancel()
        dismissWork = nil
        panel?.orderOut(nil)
        panel = nil
    }
}
