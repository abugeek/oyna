import AppKit
import OynaHostFfi
import OynaHostKit
import OynaStreamCore

/// The window one viewer session lives in.
///
/// The video view fills the content and a thin status line sits at the
/// bottom, so reconnecting, a closed link and a refused connection are visible
/// without a dialog interrupting the session.
@MainActor
final class ViewerWindowController: NSObject, NSWindowDelegate {
    /// The renderer attached to the video view. The bridge must push here,
    /// not to a second renderer with no window.
    var renderer: ViewerRenderer { video.renderer }
    let audio = ViewerAudioPlayer()
    private let window: NSWindow
    private let video: ViewerVideoView
    private let statusLabel = NSTextField(labelWithString: "Connecting…")
    private let label: String
    private var onClose: (() -> Void)?
    private var closingFromModel = false

    init(label: String, onClose: @escaping () -> Void) {
        self.label = label
        self.onClose = onClose
        let frame = NSRect(x: 0, y: 0, width: 1280, height: 800)
        video = ViewerVideoView(frame: frame)
        window = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered,
            defer: false
        )
        super.init()

        let content = NSView(frame: frame)
        video.frame = NSRect(x: 0, y: 0, width: frame.width, height: frame.height - 26)
        video.autoresizingMask = [.width, .height]
        statusLabel.frame = NSRect(x: 12, y: 4, width: frame.width - 24, height: 18)
        statusLabel.autoresizingMask = [.width]
        statusLabel.font = .systemFont(ofSize: 11)
        statusLabel.textColor = .secondaryLabelColor
        statusLabel.lineBreakMode = .byTruncatingTail
        content.addSubview(video)
        content.addSubview(statusLabel)
        window.contentView = content
        window.title = "Oyna — \(label)"
        window.isReleasedWhenClosed = false
        window.acceptsMouseMovedEvents = true
        window.delegate = self
        window.center()
    }

    func show() {
        window.makeKeyAndOrderFront(nil)
        video.needsLayout = true
        video.layoutSubtreeIfNeeded()
        renderer.layout(in: video)
        window.makeFirstResponder(video)
        NSApp.activate(ignoringOtherApps: true)
    }

    func bind(session: RemoteSession) {
        video.onPointer = { x, y, buttons, action, scrollX, scrollY in
            session.sendPointer(
                x: x,
                y: y,
                buttons: buttons,
                action: action,
                scrollX: scrollX,
                scrollY: scrollY
            )
        }
        video.onKey = { down, keysym in
            session.sendKey(down: down, keysym: keysym)
        }
        session.setAudio(enabled: true)
        window.makeFirstResponder(video)
        log("viewer: input bound (first responder=\(String(describing: window.firstResponder)))")
    }

    func update(_ info: ViewerStreamInfo) {
        video.inputWidth = CGFloat(info.inputWidth)
        video.inputHeight = CGFloat(info.inputHeight)
        let transport = info.udp ? "UDP" : "TCP"
        let security = info.encrypted ? "TLS" : "plain"
        statusLabel.stringValue =
            "\(info.width)×\(info.height) @ \(info.fps) · codec \(info.codec) · \(transport) · \(security)"
    }

    func setStatus(_ text: String) {
        statusLabel.stringValue = text
    }

    func showClosed(_ reason: String) {
        statusLabel.stringValue = "Session ended: \(reason)"
        statusLabel.textColor = .secondaryLabelColor
        log("viewer: session window closed: \(reason)")
    }

    func showFailure(_ message: String) {
        statusLabel.stringValue = "Could not connect: \(message)"
        statusLabel.textColor = .systemRed
        window.title = "Oyna — \(label)"
        log("viewer: window failure: \(message)")
    }

    func closeFromModel() {
        closingFromModel = true
        window.close()
    }

    func windowWillClose(_ notification: Notification) {
        audio.stop()
        let callback = onClose
        onClose = nil
        if !closingFromModel {
            callback?()
        }
    }
}
