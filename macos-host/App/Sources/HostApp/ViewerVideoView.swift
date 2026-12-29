import AVFoundation
import AppKit
import CoreMedia
import CoreVideo
import OynaHostKit
import OynaRender
import OynaStreamCore
import VideoToolbox

/// The session window's content: decoded video plus pointer and key input.
final class ViewerVideoView: NSView {
    let renderer = ViewerRenderer(diagnose: { log($0) })
    var inputWidth: CGFloat = 2560
    var inputHeight: CGFloat = 1440
    var onPointer: ((UInt16, UInt16, UInt8, UInt8, Int16, Int16) -> Void)?
    var onKey: ((Bool, UInt32) -> Void)?
    /// Files dropped on the picture are offered to the remote computer.
    var onFiles: (([URL]) -> Void)?
    private var buttons: UInt8 = 0
    /// The last point inside the picture. A release that lands on the letterbox
    /// or outside the window still has to reach the host: a lost release latches
    /// the button down there, and every later click arrives as a drag.
    private var lastPoint: (x: UInt16, y: UInt16)?
    private var trackingArea: NSTrackingArea?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        renderer.attach(to: self)
        registerForDraggedTypes([.fileURL])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var acceptsFirstResponder: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea { removeTrackingArea(trackingArea) }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.activeInKeyWindow, .mouseMoved, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    override func layout() {
        super.layout()
        renderer.layout(in: self)
    }

    // MARK: - File drop

    private func fileURLs(_ info: NSDraggingInfo) -> [URL] {
        let options: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
        let items = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self],
            options: options
        )
        return (items as? [URL]) ?? []
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        let urls = fileURLs(sender)
        return urls.isEmpty ? [] : .copy
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        fileURLs(sender).isEmpty ? [] : .copy
    }

    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
        !fileURLs(sender).isEmpty
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let urls = fileURLs(sender)
        guard !urls.isEmpty, let onFiles else { return false }
        onFiles(urls)
        return true
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil {
            // The session window is going away: never leave a button latched on
            // the host, or the next session starts mid-drag.
            releaseButtons()
        }
        needsLayout = true
        layoutSubtreeIfNeeded()
        renderer.layout(in: self)
    }

    private func remotePoint(for event: NSEvent) -> (UInt16, UInt16)? {
        guard inputWidth > 0, inputHeight > 0, bounds.width > 0, bounds.height > 0 else {
            return nil
        }
        let scale = min(bounds.width / inputWidth, bounds.height / inputHeight)
        let shownWidth = inputWidth * scale
        let shownHeight = inputHeight * scale
        let originX = (bounds.width - shownWidth) / 2
        let originY = (bounds.height - shownHeight) / 2
        let point = convert(event.locationInWindow, from: nil)
        let nx = (point.x - originX) / max(1, shownWidth)
        let ny = (point.y - originY) / max(1, shownHeight)
        guard nx >= 0, nx <= 1, ny >= 0, ny <= 1 else { return nil }
        let x = UInt16((nx * inputWidth).rounded().clamped(to: 0...inputWidth))
        let y = UInt16(((1 - ny) * inputHeight).rounded().clamped(to: 0...inputHeight))
        return (x, y)
    }

    /// Sends one pointer event. Returns `false` when nothing reached the host.
    ///
    /// A move outside the picture is dropped on purpose: the remote cursor must
    /// not jump to the edge when the pointer crosses the letterbox. A press or
    /// a release is never dropped — it falls back to the last point inside the
    /// picture, because a lost release leaves the button held on the host.
    @discardableResult
    private func send(_ event: NSEvent, action: UInt8) -> Bool {
        let point = remotePoint(for: event)
        if let point {
            lastPoint = point
        } else if action == 0 {
            Self.noteInput("pointer outside the picture (\(event.type.rawValue))")
            return false
        }
        guard let (x, y) = point ?? lastPoint else {
            Self.noteInput("pointer outside the picture (\(event.type.rawValue))")
            return false
        }
        Self.noteInput("pointer x=\(x) y=\(y) buttons=\(buttons) action=\(action)")
        onPointer?(x, y, buttons, action, 0, 0)
        return true
    }

    /// Rate-limited input logging, enabled with `OYNA_VIEWER_INPUT_LOG=1`
    /// when a session's pointer or keyboard needs diagnosing. Off by default:
    /// a normal session would otherwise write a line every couple of seconds.
    private static var inputCount = 0
    private static var lastInput = Date.distantPast
    static func noteInput(_ text: String) {
        guard ProcessInfo.processInfo.environment["OYNA_VIEWER_INPUT_LOG"] != nil else {
            return
        }
        inputCount += 1
        let now = Date()
        guard inputCount <= 5 || now.timeIntervalSince(lastInput) >= 2 else { return }
        lastInput = now
        log("viewer: \(text)")
    }

    private func buttonBit(for event: NSEvent) -> UInt8 {
        switch event.buttonNumber {
        case 0: return 1
        case 1: return 2
        default: return 4
        }
    }

    /// Latches a press, and unlatches it again if the host never saw it, so the
    /// mask can never claim a button the host does not hold.
    private func press(_ event: NSEvent) {
        let previous = buttons
        buttons |= buttonBit(for: event)
        if !send(event, action: 1) {
            buttons = previous
        }
    }

    /// Releases a button. The mask is cleared first so the release carries the
    /// new state; `send` falls back to the last point inside the picture, so a
    /// release outside the window still reaches the host.
    private func release(_ event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event, action: 2)
    }

    /// Releases every button this view still holds, for teardown.
    func releaseButtons() {
        guard buttons != 0 else { return }
        buttons = 0
        if let (x, y) = lastPoint {
            onPointer?(x, y, 0, 2, 0, 0)
        }
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        press(event)
    }

    override func mouseUp(with event: NSEvent) {
        release(event)
    }

    override func rightMouseDown(with event: NSEvent) {
        press(event)
    }

    override func rightMouseUp(with event: NSEvent) {
        release(event)
    }

    override func otherMouseDown(with event: NSEvent) {
        press(event)
    }

    override func otherMouseUp(with event: NSEvent) {
        release(event)
    }

    override func mouseMoved(with event: NSEvent) { send(event, action: 0) }
    override func mouseDragged(with event: NSEvent) { send(event, action: 0) }
    override func rightMouseDragged(with event: NSEvent) { send(event, action: 0) }
    override func otherMouseDragged(with event: NSEvent) { send(event, action: 0) }

    override func scrollWheel(with event: NSEvent) {
        guard let (x, y) = remotePoint(for: event) else { return }
        let scrollX = Int16(event.scrollingDeltaX.rounded().clamped(to: -32768...32767))
        let scrollY = Int16(event.scrollingDeltaY.rounded().clamped(to: -32768...32767))
        onPointer?(x, y, buttons, 3, scrollX, scrollY)
    }

    override func keyDown(with event: NSEvent) {
        guard let keysym = event.keysym else {
            Self.noteInput("key \(event.keyCode) has no keysym")
            return
        }
        Self.noteInput("key down \(event.keyCode) keysym=\(keysym)")
        onKey?(true, keysym)
    }

    override func keyUp(with event: NSEvent) {
        guard let keysym = event.keysym else { return }
        Self.noteInput("key up \(event.keyCode) keysym=\(keysym)")
        onKey?(false, keysym)
    }

    override func flagsChanged(with event: NSEvent) {
        let down: Bool
        switch event.keyCode {
        case 56, 60: down = event.modifierFlags.contains(.shift)
        case 59, 62: down = event.modifierFlags.contains(.control)
        case 58, 61: down = event.modifierFlags.contains(.option)
        case 55, 54: down = event.modifierFlags.contains(.command)
        default: return
        }
        guard let keysym = event.keysym else { return }
        onKey?(down, keysym)
    }
}

private extension NSEvent {
    /// X11 keysym for this event, the vocabulary both hosts inject.
    var keysym: UInt32? {
        switch keyCode {
        case 36: return 0xff0d // Return
        case 48: return 0xff09 // Tab
        case 51: return 0xff08 // Backspace
        case 53: return 0xff1b // Escape
        case 76: return 0xff8d // Keypad Enter
        case 117: return 0xffff // Forward Delete
        case 114: return 0xff63 // Insert / Help
        case 115: return 0xff50 // Home
        case 119: return 0xff57 // End
        case 116: return 0xff55 // Page Up
        case 121: return 0xff56 // Page Down
        case 123: return 0xff51 // Left
        case 124: return 0xff53 // Right
        case 125: return 0xff54 // Down
        case 126: return 0xff52 // Up
        case 122: return 0xffbe // F1
        case 120: return 0xffbf // F2
        case 99: return 0xffc0 // F3
        case 118: return 0xffc1 // F4
        case 96: return 0xffc2 // F5
        case 97: return 0xffc3 // F6
        case 98: return 0xffc4 // F7
        case 100: return 0xffc5 // F8
        case 101: return 0xffc6 // F9
        case 109: return 0xffc7 // F10
        case 103: return 0xffc8 // F11
        case 111: return 0xffc9 // F12
        case 56, 60: return 0xffe1 // Shift
        case 59, 62: return 0xffe3 // Control
        case 58, 61: return 0xffe9 // Option
        case 55, 54: return 0xffe7 // Command -> Meta
        default:
            guard let scalar = charactersIgnoringModifiers?.unicodeScalars.first else {
                return nil
            }
            return scalar.value
        }
    }
}

extension Comparable {
    func clamped(to range: ClosedRange<Self>) -> Self {
        min(max(self, range.lowerBound), range.upperBound)
    }
}
