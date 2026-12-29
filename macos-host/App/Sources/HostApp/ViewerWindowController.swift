import AppKit
import OynaHostFfi
import OynaHostKit
import OynaRender
import OynaDrop
import OynaStreamCore
import SwiftUI

/// What the session control shows. Main thread only.
@MainActor
final class SessionChrome: ObservableObject {
    let deviceName: String
    @Published var quality: StreamQuality = .connecting
    /// File progress or a short message, in its own row under the capsule.
    @Published var transient: String?
    @Published var transientIsError = false
    /// The capsule is on screen.
    @Published var controlsVisible = true
    @Published var drawing = false
    @Published var readingPicture = false
    @Published var fullScreen = false
    /// Shown over the last frame: reconnecting, unreachable, ended.
    @Published var veil: String?
    @Published var veilOffersClose = false
    /// Shown under the name while connecting, when a person has to answer there.
    @Published var waiting: String?
    /// One technical line, only behind the developer toggle or Option (N6).
    @Published var details = ""
    /// The host's displays; the More menu offers a choice when there are two or more.
    @Published var displays: [ViewerDisplay] = []
    @Published var selectedDisplay: UInt32?
    /// Whether this Mac plays the other device's sound; Settings keeps it.
    @Published var sound = SessionSound.isOn
    /// False on a one-time visit, where the other device shares no clipboard.
    @Published var hasClipboard = true

    init(deviceName: String) {
        self.deviceName = deviceName
    }
}

/// "Play sound here", the one choice behind Settings and the session's More menu.
enum SessionSound {
    static let key = "oyna.sessionSound"
    static var isOn: Bool { UserDefaults.standard.object(forKey: key) as? Bool ?? true }
}

/// The window one session lives in (F7).
///
/// The picture fills the window. One small glass capsule at the top edge holds
/// the device name, the quality dot, files, more and end; it hides after two
/// seconds and comes back when the pointer rests at the top edge. A dropped
/// link keeps the last frame, dims it and says so (F8).
@MainActor
final class ViewerWindowController: NSObject, NSWindowDelegate {
    /// The renderer attached to the video view. The bridge must push here,
    /// not to a second renderer with no window.
    var renderer: ViewerRenderer { video.renderer }
    let audio = ViewerAudioPlayer(diagnose: { log($0) })
    var onSendFiles: (() -> Void)?
    /// Called when the session window becomes or stops being the key window.
    var onKeyChange: ((Bool) -> Void)?
    var onPictureCopy: ((Int) -> Void)?
    private var picturePasteboardCount = 0

    private let window: NSWindow
    private let video: ViewerVideoView
    private let chrome: SessionChrome
    private let capsuleHost: NSHostingView<SessionCapsule>
    private let veilHost: PassthroughHostingView<SessionVeil>
    private var onClose: ((ViewerWindowController) -> Void)?
    private var closingFromModel = false
    private var fileTimer: Timer?
    private var hideWork: DispatchWorkItem?
    private var transientWork: DispatchWorkItem?
    private var reconnectWork: [DispatchWorkItem] = []
    private var monitors: [Any] = []
    private var ink: NSHostingView<MarkCanvas>?
    private var boundSession: RemoteSession?

    init(deviceName: String, onClose: @escaping (ViewerWindowController) -> Void) {
        self.onClose = onClose
        let frame = NSRect(x: 0, y: 0, width: 1280, height: 800)
        video = ViewerVideoView(frame: frame)
        chrome = SessionChrome(deviceName: deviceName)
        window = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .closable, .resizable, .miniaturizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        capsuleHost = NSHostingView(rootView: SessionCapsule(chrome: chrome, onFiles: {}, onFullScreen: {}, onEnd: {}))
        veilHost = PassthroughHostingView(rootView: SessionVeil(chrome: chrome, onClose: {}))
        super.init()

        capsuleHost.rootView = SessionCapsule(
            chrome: chrome,
            onFiles: { [weak self] in self?.onSendFiles?() },
            onFullScreen: { [weak self] in self?.window.toggleFullScreen(nil) },
            onEnd: { [weak self] in self?.window.performClose(nil) },
            onDisplay: { [weak self] id in self?.selectDisplay(id) },
            onPictureText: { [weak self] in
                self?.picturePasteboardCount = NSPasteboard.general.changeCount
                return self?.renderer.pictureForText()
            },
            onPictureClosed: { [weak self] in
                guard let self else { return }
                let count = NSPasteboard.general.changeCount
                if count != self.picturePasteboardCount { self.onPictureCopy?(count) }
                self.showControls()
            },
            onDraw: { [weak self] in self?.toggleDrawing() },
            onSound: { [weak self] in self?.setSound($0) },
            onClipboard: { [weak self] in self?.moveClipboard(send: $0) }
        )
        veilHost.rootView = SessionVeil(chrome: chrome, onClose: { [weak self] in self?.window.close() })
        veilHost.takesPointer = { [weak chrome] in chrome?.veilOffersClose ?? false }

        let content = NSView(frame: frame)
        video.frame = content.bounds
        video.autoresizingMask = [.width, .height]
        veilHost.frame = content.bounds
        veilHost.autoresizingMask = [.width, .height]
        content.addSubview(video)
        content.addSubview(veilHost)
        content.addSubview(capsuleHost)
        window.contentView = content
        window.title = deviceName
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.backgroundColor = .black
        window.isReleasedWhenClosed = false
        window.acceptsMouseMovedEvents = true
        window.collectionBehavior.insert(.fullScreenPrimary)
        window.delegate = self
        window.contentMinSize = NSSize(width: 480, height: 270)
        window.center()
        layoutCapsule()
        installMonitors()
    }

    // MARK: - Capsule placement and hiding

    private func layoutCapsule() {
        guard let content = window.contentView else { return }
        let size = capsuleHost.fittingSize
        let top: CGFloat = window.styleMask.contains(.fullScreen) ? 10 : 34
        capsuleHost.frame = NSRect(x: (content.bounds.width - size.width) / 2,
                                   y: content.bounds.height - size.height - top,
                                   width: size.width, height: size.height)
    }

    private func installMonitors() {
        let moved = NSEvent.addLocalMonitorForEvents(matching: [.mouseMoved, .leftMouseDragged]) { [weak self] event in
            if let self, event.window === self.window { self.pointerMoved(event) }
            return event
        }
        // ⌃⌥⌘O brings the control back without the pointer (keyboard path).
        let keys = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self, event.window === self.window else { return event }
            let flags = event.modifierFlags.intersection([.control, .option, .command])
            if flags == [.control, .option, .command], event.charactersIgnoringModifiers == "o" {
                self.showControls()
                return nil
            }
            return event
        }
        monitors = [moved, keys].compactMap { $0 }
    }

    private func pointerMoved(_ event: NSEvent) {
        guard let content = window.contentView else { return }
        let point = content.convert(event.locationInWindow, from: nil)
        let nearTop = point.y > content.bounds.height - 48
        if nearTop || capsuleHost.frame.insetBy(dx: -12, dy: -12).contains(point) {
            showControls(autoHide: !capsuleHost.frame.contains(point))
        } else if chrome.controlsVisible && hideWork == nil {
            scheduleHide()
        }
    }

    private func showControls(autoHide: Bool = true) {
        refreshDisplays()
        capsuleHost.isHidden = false
        if !chrome.controlsVisible {
            withAnimation(OynaMotion.snap) { chrome.controlsVisible = true }
        }
        hideWork?.cancel()
        hideWork = nil
        if autoHide { scheduleHide() }
    }

    private func scheduleHide() {
        hideWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, self.chrome.transient == nil, self.chrome.veil == nil,
                  !self.chrome.drawing, !self.chrome.readingPicture, self.chrome.quality == .sharp else { return }
            withAnimation(OynaMotion.glide) { self.chrome.controlsVisible = false }
            // A hidden capsule must not keep the clicks at the top of the picture.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak self] in
                guard let self, !self.chrome.controlsVisible else { return }
                self.capsuleHost.isHidden = true
            }
        }
        hideWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 2, execute: work)
    }

    // MARK: - Lifecycle from the model

    func show() {
        window.makeKeyAndOrderFront(nil)
        video.needsLayout = true
        video.layoutSubtreeIfNeeded()
        renderer.layout(in: video)
        window.makeFirstResponder(video)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func toggleDrawing() {
        chrome.drawing.toggle()
        video.releaseButtons()
        if let ink {
            ink.removeFromSuperview()
            self.ink = nil
            boundSession?.drawMark(kind: 35, point: 0)
            return
        }
        let overlay = NSHostingView(rootView: MarkCanvas { [weak self] kind, location, size in
            guard let self, let session = boundSession else { return }
            if kind == 35 { session.drawMark(kind: kind, point: 0); return }
            let w = max(1, video.inputWidth), h = max(1, video.inputHeight)
            let scale = min(size.width / w, size.height / h)
            let x = (location.x - (size.width - w * scale) / 2) / (w * scale)
            let y = (location.y - (size.height - h * scale) / 2) / (h * scale)
            guard (0...1).contains(x), (0...1).contains(y) else { return }
            let packed = UInt32(x * 65535) << 16 | UInt32(y * 65535)
            session.drawMark(kind: kind, point: packed)
        })
        overlay.frame = video.frame
        overlay.autoresizingMask = [.width, .height]
        window.contentView?.addSubview(overlay, positioned: .above, relativeTo: video)
        ink = overlay
        showControls(autoHide: false)
    }

    func bind(session: RemoteSession) {
        boundSession = session
        video.onPointer = { x, y, buttons, action, scrollX, scrollY in
            session.sendPointer(x: x, y: y, buttons: buttons, action: action,
                                scrollX: scrollX, scrollY: scrollY)
        }
        video.onKey = { down, keysym in
            session.sendKey(down: down, keysym: keysym)
        }
        video.onFiles = { [weak self] urls in
            self?.send(urls, over: session)
        }
        session.setAudio(enabled: chrome.sound)
        startFilePolling(session)
        window.makeFirstResponder(video)
        log("viewer: input bound (first responder=\(String(describing: window.firstResponder)))")
    }

    func update(_ info: ViewerStreamInfo) {
        video.inputWidth = CGFloat(info.inputWidth)
        video.inputHeight = CGFloat(info.inputHeight)
        let transport = info.udp ? "UDP" : "TCP"
        let security = info.encrypted ? "TLS" : "plain"
        chrome.details = "\(info.width)×\(info.height) @ \(info.fps) · codec \(info.codec) · \(transport) · \(security)"
        refreshDisplays()
        pictureReturned()
    }

    private func pictureReturned() {
        reconnectWork.forEach { $0.cancel() }
        reconnectWork = []
        withAnimation(OynaMotion.glide) {
            chrome.quality = .sharp
            chrome.veil = nil
            chrome.veilOffersClose = false
        }
        layoutCapsule()
        scheduleHide()
    }

    /// Send files dropped on the session, then show their progress.
    func send(_ urls: [URL], over session: RemoteSession) {
        guard !urls.isEmpty else { return }
        do {
            try session.sendFiles(paths: urls.map(\.path))
            let count = urls.count
            showTransient(count == 1
                          ? L("session.sending_one", "Sending 1 file…")
                          : LF("session.sending_many", "Sending %d files…", count), seconds: 30)
            startFilePolling(session)
        } catch {
            log("viewer: could not send files: \(error)")
            showTransient(L("session.send_failed", "The files couldn't be sent"), seconds: 4, error: true)
        }
    }

    private func refreshDisplays() {
        guard let boundSession else { return }
        let displays = boundSession.displays()
        if displays.map(\.id) != chrome.displays.map(\.id) {
            chrome.displays = displays
        }
    }

    private func selectDisplay(_ id: UInt32) {
        guard let boundSession else { return }
        boundSession.selectDisplay(displayId: id)
        chrome.selectedDisplay = id
    }

    private func setSound(_ on: Bool) {
        UserDefaults.standard.set(on, forKey: SessionSound.key)
        chrome.sound = on
        boundSession?.setAudio(enabled: on)
    }

    private func moveClipboard(send: Bool) {
        guard let boundSession else { return }
        guard send else { return boundSession.requestClipboard() }
        guard let text = NSPasteboard.general.string(forType: .string), !text.isEmpty else {
            Task.detached { _ = boundSession.sendClipboardPicture(again: true) }
            return
        }
        do {
            try boundSession.sendClipboard(text: text)
        } catch {
            log("viewer: clipboard not sent: \(error)")
        }
    }

    /// A one-time visit waits for the person at the other device.
    func waitForVisit() {
        chrome.hasClipboard = false
        chrome.waiting = LF("session.waiting_visit", "Waiting for %@ to allow it…", chrome.deviceName)
    }

    private func startFilePolling(_ session: RemoteSession) {
        fileTimer?.invalidate()
        fileTimer = Timer.scheduledTimer(withTimeInterval: 0.4, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in self?.pollFiles(session) }
        }
    }

    private func pollFiles(_ session: RemoteSession) {
        guard let progress = session.fileProgress() else { return }
        if progress.state == 2 {
            fileTimer?.invalidate()
            fileTimer = nil
            log("viewer: \(progress.detail)")
            showTransient(progress.detail, seconds: 4, error: progress.outcome == 5)
        } else {
            showTransient(progress.detail, seconds: 30)
        }
    }

    private func showTransient(_ message: String, seconds: TimeInterval, error: Bool = false) {
        chrome.transient = message
        chrome.transientIsError = error
        showControls(autoHide: false)
        transientWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.chrome.transient = nil
            self.chrome.transientIsError = false
            self.scheduleHide()
        }
        transientWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: work)
    }

    /// A short message from the other device.
    func setStatus(_ text: String) {
        // The resume path speaks in "Reconnecting…" / "Reconnected…" lines.
        if text.hasPrefix("Reconnected") {
            // Audio subscriptions belong to the link. The window and its
            // original bind survive a host restart.
            boundSession?.setAudio(enabled: chrome.sound)
            pictureReturned()
        } else if text.hasPrefix("Reconnecting") {
            linkDropped()
        } else {
            showTransient(text, seconds: 4)
        }
    }

    /// F8: keep the last frame, dim it after 300 ms, and after 30 s say what
    /// is going on without closing the window.
    private func linkDropped() {
        guard chrome.quality != .reconnecting else { return }
        chrome.quality = .reconnecting
        showControls(autoHide: false)
        let dim = DispatchWorkItem { [weak self] in
            guard let self, self.chrome.quality == .reconnecting else { return }
            withAnimation(OynaMotion.glide) { self.chrome.veil = L("session.reconnecting", "Reconnecting…") }
        }
        let away = DispatchWorkItem { [weak self] in
            guard let self, self.chrome.quality == .reconnecting else { return }
            self.chrome.veil = LF("session.unreachable",
                                  "%@ isn't reachable right now. Oyna will reconnect when it's back.",
                                  self.chrome.deviceName)
            // Oyna keeps trying, but after 30 s the person also gets a way out.
            self.chrome.veilOffersClose = true
        }
        reconnectWork = [dim, away]
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: dim)
        DispatchQueue.main.asyncAfter(deadline: .now() + 30, execute: away)
    }

    func showClosed(_ reason: String) {
        reconnectWork.forEach { $0.cancel() }
        chrome.quality = .ended
        chrome.veil = LF("session.ended", "The session ended. %@", reason)
        chrome.veilOffersClose = true
        showControls(autoHide: false)
        log("viewer: session window closed: \(reason)")
    }

    func showFailure(_ message: String) {
        chrome.quality = .ended
        chrome.veil = message
        chrome.veilOffersClose = true
        showControls(autoHide: false)
        log("viewer: window failure: \(message)")
    }

    func closeFromModel() {
        closingFromModel = true
        window.close()
    }

    // MARK: - NSWindowDelegate

    func windowDidBecomeKey(_ notification: Notification) {
        if !chrome.readingPicture { onKeyChange?(true) }
    }

    func windowDidResignKey(_ notification: Notification) {
        if !chrome.readingPicture { onKeyChange?(false) }
    }

    func windowDidResize(_ notification: Notification) {
        layoutCapsule()
    }

    func windowDidEnterFullScreen(_ notification: Notification) {
        chrome.fullScreen = true
        showControls()
        layoutCapsule()
    }

    func windowDidExitFullScreen(_ notification: Notification) {
        chrome.fullScreen = false
        showControls()
        layoutCapsule()
    }

    func windowWillClose(_ notification: Notification) {
        fileTimer?.invalidate()
        fileTimer = nil
        hideWork?.cancel()
        transientWork?.cancel()
        reconnectWork.forEach { $0.cancel() }
        monitors.forEach(NSEvent.removeMonitor)
        monitors = []
        audio.stop()
        let callback = onClose
        onClose = nil
        if !closingFromModel {
            callback?(self)
        }
    }
}

/// A hosting view that lets the pointer through to the video under it, except
/// while it shows something to click (the Close button after a session ends).
final class PassthroughHostingView<Content: View>: NSHostingView<Content> {
    var takesPointer: () -> Bool = { false }

    override func hitTest(_ point: NSPoint) -> NSView? {
        takesPointer() ? super.hitTest(point) : nil
    }
}

/// The session control: name and quality · files · full screen · more · end.
struct SessionCapsule: View {
    @ObservedObject var chrome: SessionChrome
    let onFiles: () -> Void
    let onFullScreen: () -> Void
    let onEnd: () -> Void
    var onDisplay: (UInt32) -> Void = { _ in }
    var onPictureText: () -> CGImage? = { nil }
    @State private var markingStill = false
    @State private var frozenPicture: CGImage?
    var onPictureClosed: () -> Void = {}
    var onDraw: () -> Void = {}
    var onSound: (Bool) -> Void = { _ in }
    var onClipboard: (Bool) -> Void = { _ in }
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var screenAction: String {
        chrome.fullScreen ? L("session.exit_full_screen", "Exit full screen") : L("session.full_screen", "Full screen")
    }

    var body: some View {
        HStack(spacing: 4) {
            HStack(spacing: 8) {
                Circle()
                    .fill(chrome.quality.color)
                    .frame(width: 8, height: 8)
                    .accessibilityHidden(true)
                Text(chrome.deviceName)
                    .font(.callout.weight(.semibold))
                    .lineLimit(1).truncationMode(.middle).frame(maxWidth: 126)
                Text(chrome.quality.word)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize()
                    .contentTransition(.opacity)
            }
            .padding(.leading, 14)
            .padding(.trailing, 6)
            .accessibilityElement(children: .combine)

            capsuleButton("doc.badge.arrow.up", L("session.send_files", "Send files…"), action: onFiles)
            capsuleButton(chrome.fullScreen ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right",
                          screenAction, action: onFullScreen)
            Menu {
                Button(screenAction, action: onFullScreen)
                Button(L("session.send_files", "Send files…"), action: onFiles)
                if chrome.hasClipboard {
                    Menu(L("devices.clipboard", "Clipboard")) {
                        Button(L("session.clipboard_send", "Send this Mac's clipboard")) { onClipboard(true) }
                        Button(L("session.clipboard_get", "Get the other device's clipboard")) { onClipboard(false) }
                    }
                }
                if chrome.displays.count > 1 {
                    Divider()
                    Picker(L("session.display", "Display"), selection: Binding(
                        get: { chrome.selectedDisplay ?? chrome.displays.first?.id ?? 0 },
                        set: { onDisplay($0) }
                    )) {
                        ForEach(chrome.displays, id: \.id) { display in
                            Text(Self.displayLabel(display)).tag(display.id)
                        }
                    }
                    .pickerStyle(.inline)
                }
                Divider()
                Button(chrome.drawing ? L("quick.done", "Stop drawing") : L("quick.draw", "Point and draw"), action: onDraw)
                Button("quick.still") {
                    markingStill = true
                    frozenPicture = onPictureText()
                    chrome.readingPicture = true
                }
                Button("Copy text from picture") {
                    markingStill = false
                    frozenPicture = onPictureText()
                    chrome.readingPicture = true
                }
                Toggle(L("session.sound", "Sound"), isOn: Binding(get: { chrome.sound }, set: onSound))
                if DeveloperMode.showsDetails, !chrome.details.isEmpty {
                    Divider()
                    Text(chrome.details)
                }
            } label: {
                Image(systemName: "ellipsis")
                    .frame(width: 28, height: 28)
            }
            .sheet(isPresented: $chrome.readingPicture, onDismiss: { frozenPicture = nil; onPictureClosed() }) {
                VStack {
                    if markingStill { MarkedStill(image: frozenPicture) }
                    else { PictureText(image: frozenPicture) }
                    Button("Done") { chrome.readingPicture = false }.keyboardShortcut(.defaultAction)
                }
                .padding().frame(width: 580, height: 540)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help(L("session.more", "More"))
            .accessibilityLabel(L("session.more", "More"))

            Button(action: onEnd) {
                Image(systemName: "xmark")
                    .font(.callout.weight(.bold))
                    .foregroundStyle(.white)
                    .frame(width: 28, height: 28)
                    .background(Color.red.opacity(0.85), in: Circle())
            }
            .buttonStyle(.plain)
            .help(L("session.end", "End session"))
            .accessibilityLabel(LF("session.end_label", "End the session with %@", chrome.deviceName))
            .padding(.trailing, 6)
        }
        .frame(height: 40)
        .environment(\.colorScheme, .dark)
        .oynaGlass(in: Capsule(), interactive: true)
        .background(.black.opacity(0.72), in: Capsule())
        .opacity(chrome.controlsVisible ? 1 : 0)
        .offset(y: chrome.controlsVisible ? 0 : -16)
        .animation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion), value: chrome.controlsVisible)
        .padding(4)
        .fixedSize()
    }

    private func capsuleButton(_ symbol: String, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(label)
        .accessibilityLabel(label)
    }
}

/// The soft dim over the last frame while the link heals or after it ended.
struct SessionVeil: View {
    @ObservedObject var chrome: SessionChrome
    let onClose: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if chrome.quality == .connecting && chrome.veil == nil {
                HStack(spacing: 0) {
                    Color(nsColor: .windowBackgroundColor)
                        .transition(reduceMotion ? .opacity : .move(edge: .leading))
                    Color(nsColor: .windowBackgroundColor)
                        .transition(reduceMotion ? .opacity : .move(edge: .trailing))
                }
                .transition(.opacity)
                VStack(spacing: 12) {
                    OynaMark(size: 56)
                    Text(chrome.deviceName).font(.title2.bold()).lineLimit(2)
                    if let waiting = chrome.waiting {
                        Text(waiting).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    }
                    ProgressView().controlSize(.small)
                }
                .padding(32)
                .transition(.opacity)
            }
            if let message = chrome.veil {
                Color.black.opacity(0.35)
                    .allowsHitTesting(false)
                VStack(spacing: 12) {
                    if chrome.quality == .reconnecting {
                        ProgressView().controlSize(.small)
                    }
                    Text(message)
                        .font(.title3.weight(.medium))
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 420)
                    if chrome.veilOffersClose {
                        Button(L("session.close_window", "Close window"), action: onClose)
                            .oynaProminentButton()
                            .keyboardShortcut(.defaultAction)
                    }
                }
                .padding(.horizontal, 24)
                .padding(.vertical, 18)
                .environment(\.colorScheme, .dark)
                .oynaGlass(in: RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous))
                .background(.black.opacity(0.8), in: RoundedRectangle(cornerRadius: OynaRadius.card, style: .continuous))
                .transition(.opacity)
                .accessibilityElement(children: .contain)
            }
            if let message = chrome.transient {
                messageRow(message)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .ignoresSafeArea()
    }

    /// Drawn here and not in the capsule, so the row can be as wide as its text
    /// and clicks still reach the picture under it.
    private func messageRow(_ message: String) -> some View {
        HStack(spacing: 8) {
            if chrome.transientIsError {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                    .accessibilityHidden(true)
            }
            Text(message)
                .font(.callout)
                .lineLimit(4)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .environment(\.colorScheme, .dark)
        .oynaGlass(in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .background(.black.opacity(0.72), in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .frame(maxWidth: 440)
        // Just under the capsule, which sits lower while the window has a title bar.
        .padding(.top, chrome.fullScreen ? 64 : 88)
        .padding(.horizontal, 12)
        .frame(maxHeight: .infinity, alignment: .top)
        .transition(.opacity)
        .accessibilityElement(children: .combine)
    }
}

extension SessionCapsule {
    static func displayLabel(_ display: ViewerDisplay) -> String {
        let name = display.name.isEmpty
            ? LF("session.display_number", "Display %@", String(display.id + 1))
            : display.name
        guard display.width > 0, display.height > 0 else { return name }
        return "\(name) (\(display.width)×\(display.height))"
    }
}

/// Non-activating, click-through ink above the display the session is sharing.
@MainActor
final class HostMarks {
    private var task: Task<Void, Never>?
    private var panel: NSPanel?
    private var layer: CAShapeLayer?
    private var path = CGMutablePath()
    private var count = 0
    private var owner: UInt64?
    private var last = ContinuousClock.now

    func enable(_ on: Bool) {
        enableMarks(on: on)
        task?.cancel()
        clear()
        guard on else { return }
        task = Task { [weak self] in
            while !Task.isCancelled {
                self?.tick()
                do { try await Task.sleep(for: .milliseconds(self?.panel == nil ? 80 : 24)) } catch { return }
            }
        }
    }

    private func clear() {
        panel?.orderOut(nil)
        panel = nil
        layer = nil
        owner = nil
        path = CGMutablePath()
        count = 0
    }

    private func tick() {
        for _ in 0..<64 {
            let event = takeMark()
            guard event != 0 else { break }
            let tag = event >> 40
            let command = event >> 32 & 255
            if command == 35 { if tag == owner { clear() }; continue }
            let index = Int(tag & 255)
            guard NSScreen.screens.indices.contains(index) else { continue }
            let frame = NSScreen.screens[index].frame
            if owner != tag || panel?.frame != frame {
                guard command == 33 else { continue }
                clear()
                owner = tag
                let overlay = NSPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
                overlay.isOpaque = false
                overlay.backgroundColor = .clear
                overlay.ignoresMouseEvents = true
                overlay.hasShadow = false
                overlay.level = .floating
                overlay.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
                let line = CAShapeLayer()
                line.frame = CGRect(origin: .zero, size: frame.size)
                line.strokeColor = NSColor.systemOrange.cgColor
                line.fillColor = nil
                line.lineWidth = 5
                line.lineCap = .round
                line.lineJoin = .round
                overlay.contentView?.wantsLayer = true
                overlay.contentView?.layer?.addSublayer(line)
                panel = overlay
                layer = line
                overlay.orderFrontRegardless()
            }
            if count >= 512 {
                guard command == 33 else { continue }
                path = CGMutablePath()
                count = 0
            }
            let point = CGPoint(x: CGFloat(event >> 16 & 65535) * frame.width / 65535,
                                y: (1 - CGFloat(event & 65535) / 65535) * frame.height)
            if command == 33 { path.move(to: CGPoint(x: point.x - 0.2, y: point.y)) }
            path.addLine(to: point)
            count += 1
            layer?.path = path
            last = .now
        }
        if let panel {
            let age = last.duration(to: .now)
            if age > .milliseconds(2400) { clear() }
            else { panel.alphaValue = min(1, max(0, (Duration.milliseconds(2400) - age) / .milliseconds(600))) }
        }
    }
}
