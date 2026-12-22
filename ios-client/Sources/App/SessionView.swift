import OynaStreamCore
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The session (F7): the other device's screen edge to edge, with one small
/// glass capsule at the top that hides itself after two seconds. A
/// three-finger tap or the handle at the top brings it back.
struct SessionView: View {
    @Bindable var session: ClientSession
    @Bindable var onboarding: OnboardingStore
    @State private var showsKeyboard = false
    @State private var showsClipboard = false
    @State private var picksFiles = false
    @State private var controlsVisible = true
    @State private var showsStats = DeveloperMode.isOn
    @State private var touchModeChosen = false
    @State private var hideTask: Task<Void, Never>?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .top) {
                RemoteVideoView(session: session, onThreeFingerTap: showControls)
                    .ignoresSafeArea(edges: showsKeyboard ? [.horizontal, .top] : .all)
                    .overlay {
                        if showsKeyboard {
                            Color.clear
                                .contentShape(Rectangle())
                                .onTapGesture { toggleKeyboard() }
                        }
                    }

                // The on-screen gamepad (plan 06 M3): its own layer above the
                // video, never composited into the decode path. It hides while
                // a real controller is attached, so a person is never fighting
                // two pads for the same stick.
                if session.showsTouchPad || session.isEditingTouchPad {
                    TouchPadOverlay(
                        layout: session.touchPadLayout,
                        onReading: { reading in session.updateTouchPad(reading) },
                        onLook: { dx, dy in session.lookMoved(dx: dx, dy: dy) },
                        isEditing: session.isEditingTouchPad,
                        onLayoutChanged: { session.saveTouchLayout() }
                    )
                    .ignoresSafeArea()
                    .onAppear { session.attachTouchPad() }
                    .onDisappear { session.detachTouchPad() }
                }

                if session.isConnecting {
                    ReconnectingVeil(name: session.deviceName)
                        .transition(.opacity)
                }

                if session.isPaused {
                    ZStack {
                        Color.black.opacity(0.4).ignoresSafeArea()
                        Text("Paused")
                            .font(.title2.weight(.bold))
                            .foregroundStyle(.white.opacity(0.85))
                            .padding(.horizontal, 24)
                            .padding(.vertical, 12)
                            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 16))
                    }
                    .transition(.opacity)
                }

                if controlsVisible {
                    VStack(spacing: 6) {
                        capsule
                        if let mismatch = session.tierMismatchNotice {
                            HStack(spacing: 8) {
                                Text(mismatch)
                                    .font(.caption.weight(.medium))
                                Button("OK") { session.tierMismatchNotice = nil }
                                    .font(.caption.weight(.semibold))
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .glassEffect(.regular, in: .capsule)
                        } else if !onboarding.hasSeenHint("first_session_pill") {
                            HStack(spacing: 8) {
                                Text("Tip: Tap with three fingers or use the top handle anytime to show controls.")
                                    .font(.caption)
                                Button("Got it") { onboarding.markHintSeen("first_session_pill") }
                                    .font(.caption.weight(.semibold))
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .glassEffect(.regular, in: .capsule)
                        }
                        if let chip = session.modeChip {
                            modeChip(chip)
                        }
                        if session.files.phase != .idle {
                            FileTransferRow(transfer: session.files)
                        }
                        if session.incoming.phase != .idle {
                            IncomingFilesRow(incoming: session.incoming, onCancel: session.cancelIncomingFiles)
                        }
                        if session.copiedHere, session.clipboardSyncOffered {
                            CopiedHereChip(session: session)
                        }
                    }
                    .padding(.top, 8)
                    .transition(.move(edge: .top).combined(with: .opacity))
                } else {
                    handle
                }

                if showsStats { stats }
            }
            .onAppear {
                chooseTouchMode(for: geometry.size)
                session.loadTouchLayout(portrait: geometry.size.height > geometry.size.width)
            }
            .onChange(of: geometry.size) {
                chooseTouchMode(for: geometry.size)
                session.loadTouchLayout(portrait: geometry.size.height > geometry.size.width)
            }
        }
        .safeAreaBar(edge: .bottom) {
            if showsKeyboard { RemoteKeyboardView(session: session) }
        }
        .statusBarHidden(!controlsVisible)
        .persistentSystemOverlays(controlsVisible ? .automatic : .hidden)
        .onAppear { scheduleHide() }
        .onChange(of: session.isConnecting) { session.isConnecting ? showControls() : scheduleHide() }
        .sheet(isPresented: $showsClipboard) { ClipboardView(session: session) }
        .fileImporter(isPresented: $picksFiles, allowedContentTypes: [.item],
                      allowsMultipleSelection: true) { result in
            if case .success(let urls) = result, !urls.isEmpty { session.sendFiles(urls) }
        }
        .onChange(of: showsClipboard) { if !showsClipboard { showControls() } }
        .animation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion), value: controlsVisible)
        .animation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion), value: session.isConnecting)
    }

    /// name and quality · keyboard · touch mode · more · end
    private var capsule: some View {
        GlassEffectContainer {
            HStack(spacing: 6) {
                HStack(spacing: 8) {
                    Circle().fill(session.qualityColor).frame(width: 8, height: 8)
                    // Stacked, so the quality word does not cut the name short.
                    VStack(alignment: .leading, spacing: 0) {
                        Text(session.deviceName).font(.footnote.weight(.semibold)).lineLimit(2)
                        Text(session.qualityWord).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                    }
                    .minimumScaleFactor(0.85)
                }
                .padding(.leading, 14)
                .accessibilityElement(children: .combine)

                capsuleButton("Keyboard", "keyboard", id: "keyboardButton", action: toggleKeyboard)
                capsuleButton(session.trackpadMode ? "Trackpad" : "Direct touch",
                              session.trackpadMode ? "cursorarrow" : "hand.point.up.left",
                              id: "pointerModeButton") {
                    session.releaseInput()
                    touchModeChosen = true
                    session.trackpadMode.toggle()
                }
                if session.offersGameMode {
                    modeButton
                }
                if session.isEditingTouchPad {
                    capsuleButton("Reset layout", "arrow.counterclockwise", id: "resetPadButton") {
                        session.resetTouchLayout()
                    }
                }
                if session.showsTouchPad || session.isEditingTouchPad {
                    capsuleButton(
                        session.isEditingTouchPad ? "Done editing" : "Edit layout",
                        session.isEditingTouchPad ? "checkmark" : "pencil.tip",
                        id: "editPadButton"
                    ) {
                        session.setEditingTouchPad(!session.isEditingTouchPad)
                    }
                }
                Menu {
                    ViewerControls(session: session)
                    qualityMenu
                    Button(session.isPaused ? "Resume video" : "Pause video",
                           systemImage: session.isPaused ? "play.fill" : "pause.fill") {
                        session.togglePause()
                    }
                    Button("Use TCP connection", systemImage: "network") {
                        session.triggerTcpFallback()
                    }
                    if session.features.audio {
                        Menu("Audio output", systemImage: "speaker.wave.2") {
                            ForEach(AudioOutputRoute.allCases) { route in
                                Button {
                                    session.setAudioOutput(route)
                                } label: {
                                    if session.settings.audioOutput == route {
                                        Label(route.label, systemImage: "checkmark")
                                    } else {
                                        Text(route.label)
                                    }
                                }
                            }
                        }
                    }
                    if session.features.clipboard {
                        Button("Clipboard", systemImage: "doc.on.clipboard") { showsClipboard = true }
                    }
                    if session.canSendFiles {
                        Button("Send files", systemImage: "square.and.arrow.up.on.square") { picksFiles = true }
                            .disabled(session.files.isBusy)
                            .accessibilityIdentifier("sendFilesButton")
                    }
                    if session.features.displays.count > 1 {
                        Menu("Display", systemImage: "display.2") {
                            ForEach(session.features.displays) { display in
                                Button(display.name) { session.selectDisplay(display.id) }
                            }
                        }
                    }
                    if DeveloperMode.isOn {
                        Button(showsStats ? "Hide details" : "Show details", systemImage: "chart.xyaxis.line") {
                            showsStats.toggle()
                        }
                    }
                } label: {
                    Image(systemName: "ellipsis").frame(width: 40, height: 40)
                }
                .accessibilityLabel("More")
                capsuleButton("Hide controls", "chevron.up", id: "hideControlsButton") {
                    controlsVisible = false
                }
                Button(role: .destructive, action: session.disconnect) {
                    Image(systemName: "xmark")
                        .font(.caption.weight(.bold))
                        .frame(width: 30, height: 30)
                }
                .buttonStyle(.glassProminent)
                .tint(.red)
                .buttonBorderShape(.circle)
                .controlSize(.small)
                .accessibilityLabel("End")
                .accessibilityIdentifier("endSession")
                .padding(.trailing, 6)
            }
            .frame(height: 48)
            .glassEffect(.regular.interactive(), in: .capsule)
        }
        .padding(.horizontal)
        .simultaneousGesture(TapGesture().onEnded { scheduleHide() })
    }

    /// The Desk/Game/Auto switch, as one compact icon on a phone.
    ///
    /// The plan asks for a segmented control on a desktop and a compact icon on
    /// a phone; the capsule has five controls already, so the icon opens the
    /// three choices. "Auto" is the absence of a pin, which is why it is a
    /// separate action rather than a third segment.
    private var qualityMenu: some View {
        let maxHz = max(30, Int(UIScreen.main.maximumFramesPerSecond))
        let fpsChoices = [30, 60, 90, 120].filter { $0 <= maxHz }
        let resolutions: [(String, Int, Int)] = [
            ("4K (3840×2160)", 3840, 2160),
            ("1440p (2560×1440)", 2560, 1440),
            ("1080p (1920×1080)", 1920, 1080),
            ("720p (1280×720)", 1280, 720),
            ("540p (960×540)", 960, 540),
        ]
        let bitrates = [4_000, 8_000, 12_000, 20_000, 35_000, 50_000]
        let activeWidth = session.settings.automaticQuality
            ? (session.stream.map { Int($0.width) } ?? session.settings.width)
            : session.settings.width
        let activeHeight = session.settings.automaticQuality
            ? (session.stream.map { Int($0.height) } ?? session.settings.height)
            : session.settings.height
        let activeFps = session.settings.automaticQuality
            ? (session.stream.map { Int($0.fps) } ?? session.settings.fps)
            : session.settings.fps
        return Menu("Quality", systemImage: "slider.horizontal.3") {
            Menu("Auto profile") {
                ForEach(StreamIntent.allCases) { intent in
                    Button {
                        session.applyAutomaticProfile(intent)
                    } label: {
                        Label(
                            intent.name,
                            systemImage: session.settings.automaticQuality && session.settings.intent == intent
                                ? "checkmark" : "sparkles"
                        )
                    }
                }
            }
            Menu("Resolution") {
                if activeWidth > 0, activeHeight > 0, !resolutions.contains(where: { $0.1 == activeWidth }) {
                    Button {
                        session.applyLiveResolution(width: activeWidth, height: activeHeight)
                    } label: {
                        Label("\(activeWidth)×\(activeHeight) (Current)", systemImage: "checkmark")
                    }
                }
                ForEach(resolutions, id: \.1) { label, width, height in
                    Button {
                        session.applyLiveResolution(width: width, height: height)
                    } label: {
                        Label(
                            label,
                            systemImage: activeWidth == width
                                ? "checkmark" : "rectangle.arrowtriangle.2.outward"
                        )
                    }
                }
            }
            Menu("Frame rate") {
                if activeFps > 0, !fpsChoices.contains(activeFps) {
                    Button {
                        session.applyLiveFrameRate(activeFps)
                    } label: {
                        Label("\(activeFps) fps (Current)", systemImage: "checkmark")
                    }
                }
                ForEach(fpsChoices, id: \.self) { fps in
                    Button {
                        session.applyLiveFrameRate(fps)
                    } label: {
                        Label(
                            "\(fps) fps",
                            systemImage: activeFps == fps
                                ? "checkmark" : "speedometer"
                        )
                    }
                }
            }
            Menu("Max bitrate") {
                ForEach(bitrates, id: \.self) { kbps in
                    Button {
                        session.applyLiveBitrateCap(kbps)
                    } label: {
                        Label(
                            "\(kbps / 1_000) Mbps",
                            systemImage: session.settings.bitrate == kbps ? "checkmark" : "gauge.with.dots.needle.67percent"
                        )
                    }
                }
            }
        }
    }

    private var modeButton: some View {
        Menu {
            Button {
                session.setMode(.desk)
            } label: {
                Label("Desk", systemImage: session.mode == .desk && session.modePinned
                    ? "checkmark" : "desktopcomputer")
            }
            Button {
                session.setMode(.game)
            } label: {
                Label("Game", systemImage: session.mode == .game && session.modePinned
                    ? "checkmark" : "gamecontroller")
            }
            Button {
                session.setModeAuto()
            } label: {
                Label("Auto", systemImage: session.modePinned ? "wand.and.stars" : "checkmark")
            }
        } label: {
            Image(systemName: session.mode == .game ? "gamecontroller.fill" : "desktopcomputer")
                .frame(width: 40, height: 40)
        }
        .accessibilityLabel(session.mode == .game ? "Game mode" : "Desk mode")
        .accessibilityHint("Choose Desk, Game or Auto")
        .accessibilityIdentifier("modeButton")
    }

    /// "Game mode" for three seconds after an automatic switch, with an Undo
    /// that pins Desk — the plan's chip, so an automatic switch is never
    /// something that happened without a way back.
    private func modeChip(_ mode: SessionModeFfi) -> some View {
        HStack(spacing: 10) {
            Image(systemName: mode == .game ? "gamecontroller.fill" : "desktopcomputer")
            Text(mode == .game ? "Game mode" : "Desk mode")
                .font(.subheadline.weight(.semibold))
            Button("Undo") {
                session.setMode(mode == .game ? .desk : .game)
            }
            .font(.subheadline.weight(.semibold))
            .accessibilityIdentifier("modeChipUndo")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassEffect(.regular, in: .capsule)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("modeChip")
    }

    /// A minimal grabber on iPhone (to keep the video unobstructed) or a pill on iPad.
    private var handle: some View {
        Button(action: showControls) {
            Group {
                if UIDevice.current.userInterfaceIdiom == .phone {
                    Capsule()
                        .fill(.white.opacity(0.45))
                        .frame(width: 44, height: 5)
                        .padding(.horizontal, 24)
                        .padding(.vertical, 10)
                } else {
                    HStack(spacing: 6) {
                        Image(systemName: "chevron.down")
                            .font(.caption.weight(.semibold))
                        Text("Controls")
                            .font(.caption.weight(.semibold))
                    }
                    .foregroundStyle(.white)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .glassEffect(.regular.interactive(), in: .capsule)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.top, UIDevice.current.userInterfaceIdiom == .phone ? 0 : 4)
        .accessibilityLabel("Show controls")
        .accessibilityIdentifier("showControls")
    }

    private func capsuleButton(_ title: LocalizedStringKey, _ symbol: String, id: String,
                               action: @escaping () -> Void) -> some View {
        Button(action: { action(); scheduleHide() }) {
            Image(systemName: symbol).frame(width: 40, height: 40)
        }
        .accessibilityLabel(title)
        .accessibilityIdentifier(id)
    }

    /// Technical details, only behind the developer toggle (N6).
    private var stats: some View {
        VStack(alignment: .leading, spacing: 4) {
            StreamStatsView(session: session)
            Text("Display \(session.stream?.displayID ?? 0)\(session.stream.map { " · \($0.codec.name)" } ?? "") · Reconnects \(session.reconnectCount)")
                .accessibilityIdentifier("sessionDetails")
            Text("Decoded \(session.decodedFrames) frames")
                .monospacedDigit()
                .accessibilityIdentifier("decodedFrames")
            if session.features.audio {
                let dropDetails = session.metrics.audioDroppedBuffers > 0
                    ? " (late \(session.metrics.audioDropLate), early \(session.metrics.audioDropEarly), queue \(session.metrics.audioDropQueueAhead), dec \(session.metrics.audioDecodeErrors), lost \(session.metrics.audioLostFrames))"
                    : ""
                Text("Audio \(session.metrics.audioPlayedBuffers) played · \(session.metrics.audioDroppedBuffers) dropped\(dropDetails)")
                    .accessibilityIdentifier("audioBuffers")
            }
            if !session.notice.isEmpty { Text(session.notice) }
        }
        .font(.caption2)
        .foregroundStyle(.white)
        .padding(10)
        .background(.black.opacity(0.55), in: .rect(cornerRadius: 10))
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
        .allowsHitTesting(false)
    }

    /// Phone portrait = trackpad under the picture; phone landscape and tablet
    /// = direct touch (F7). A choice the person made wins for this session.
    private func chooseTouchMode(for size: CGSize) {
        guard !touchModeChosen else { return }
        let phone = UIDevice.current.userInterfaceIdiom == .phone
        let wanted = phone && size.height > size.width
        if session.trackpadMode != wanted {
            session.releaseInput()
            session.trackpadMode = wanted
        }
    }

    private func showControls() {
        controlsVisible = true
    }

    private func scheduleHide() {
        hideTask?.cancel()
        guard !session.isConnecting, !session.isEditingTouchPad else { return }
        hideTask = Task { @MainActor in
            do { try await Task.sleep(for: .seconds(2.5)) } catch { return }
            guard !session.isConnecting, !session.isEditingTouchPad else { return }
            controlsVisible = false
        }
    }

    private func toggleKeyboard() {
        session.releaseInput()
        showsKeyboard.toggle()
    }
}

/// F8: dim softly and say so; the screen stays open while the link heals.
private struct ReconnectingVeil: View {
    let name: String
    @State private var longWait = false

    var body: some View {
        ZStack {
            Color.black.opacity(0.35).ignoresSafeArea()
            VStack(spacing: 12) {
                ProgressView()
                Text(longWait
                     ? "\(name) isn't reachable right now. Oyna will reconnect when it's back."
                     : "Reconnecting…")
                    .font(.headline)
                    .multilineTextAlignment(.center)
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 18)
            .frame(maxWidth: 360)
            .glassEffect(.regular, in: .rect(cornerRadius: 24))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .allowsHitTesting(false)
        .task {
            do { try await Task.sleep(for: .seconds(30)) } catch { return }
            longWait = true
        }
    }
}
