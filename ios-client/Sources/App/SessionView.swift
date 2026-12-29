import OynaDrop
import OynaRender
import OynaStreamCore
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The session (F7): the other device's screen edge to edge, with one small
/// glass bar at the top that hides itself after two seconds. A three-finger
/// tap or the handle at the top brings it back. On a phone held upright, or in
/// an iPad window of that shape, the picture docks under the bar, which then
/// stays, and the rest of the screen is a trackpad with a key row. A whole iPad
/// held upright does the same once the person picks the trackpad.
struct SessionView: View {
    @Bindable var session: ClientSession
    @Bindable var onboarding: OnboardingStore
    @State private var revealed = false
    private enum ControlSheet: String, Identifiable {
        case displays, touch, clipboard, gestures, pictureText, still
        var id: String { rawValue }
    }
    @State private var drawing = false
    @State private var frozenPicture: CGImage?
    @State private var controlSheet: ControlSheet?
    @State private var showsMore = false
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @State private var showsKeyboard = false
    @State private var picksFiles = false
    /// Send files was chosen in More: the picker opens once that sheet is gone.
    @State private var picksFilesNext = false
    @State private var controlsVisible = true
    @State private var showsStats = DeveloperMode.isOn
    @State private var touchModeChosen = false
    @State private var hideTask: Task<Void, Never>?
    /// Kept through a reconnect, when the stream is briefly gone, so the picture
    /// doesn't jump out of the dock and back.
    @State private var videoAspect: Double?
    /// The window without the keyboard's cut, which can make it look landscape.
    @State private var windowSize = CGSize.zero
    @State private var trackpadUsed = false
    @State private var dockModifiers = KeyModifiers()
    @Environment(\.horizontalSizeClass) private var widthClass
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { geometry in
            let dock = dockedVideo(in: geometry)
            ZStack(alignment: .top) {
                RemoteVideoView(session: session, dock: dock, drawing: drawing, onThreeFingerTap: showControls, onInput: {
                    if isDocked {
                        if !trackpadUsed { trackpadUsed = true }
                    } else if controlsVisible && !voiceOver && !session.isEditingTouchPad && !session.isConnecting {
                        controlsVisible = false
                    }
                })
                    .ignoresSafeArea(edges: showsKeyboard ? [.horizontal, .top] : .all)
                    .overlay {
                        if showsKeyboard && !isDocked {
                            Color.clear
                                .contentShape(Rectangle())
                                .onTapGesture { toggleKeyboard() }
                        }
                    }

                // Wait for a decoded frame, not just the stream description.
                if !revealed {
                    Color.oynaObsidian.ignoresSafeArea()
                        .overlay { OynaMarkView(size: 64) }
                        .transition(reduceMotion ? .opacity : .modifier(
                            active: ShutterReveal(open: 1), identity: ShutterReveal(open: 0)
                        ))
                }

                // The on-screen gamepad (plan 06 M3): its own layer above the
                // video, never composited into the decode path. It hides while
                // a real controller is attached, so a person is never fighting
                // two pads for the same stick.
                if !drawing && (session.showsTouchPad || session.isEditingTouchPad) {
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

                if barVisible {
                    VStack(spacing: Self.barGap) {
                        sessionBar(compact: geometry.size.width < Self.compactWidth)
                        if let dock {
                            Color.clear.frame(height: dock.height).allowsHitTesting(false)
                        }
                        notice
                        if session.incoming.phase != .idle {
                            IncomingFilesRow(incoming: session.incoming, onCancel: session.cancelIncomingFiles)
                        }
                        if session.copiedHere, session.clipboardSyncOffered {
                            CopiedHereChip(session: session)
                        }
                        if dock != nil, revealed, !session.isConnecting, !session.isPaused { trackpadDock }
                    }
                    .padding(.top, barTop(in: geometry))
                    .transition(.move(edge: .top).combined(with: .opacity))
                } else {
                    VStack(spacing: 0) {
                        handle
                        // The bar hides on the next touch; a message stays its few seconds.
                        messageRow
                    }
                }

                if showsStats { stats }
            }
            .onAppear {
                chooseTouchMode()
                session.loadTouchLayout(portrait: isPortrait(geometry.size))
            }
            .onChange(of: geometry.size) {
                chooseTouchMode()
                session.loadTouchLayout(portrait: isPortrait(geometry.size))
            }
        }
        .safeAreaBar(edge: .bottom) {
            if showsKeyboard { RemoteKeyboardView(session: session) }
        }
        .background {
            Color.clear.ignoresSafeArea()
                .onGeometryChange(for: CGSize.self, of: \.size) { windowSize = $0 }
        }
        // On iPad a returning status bar would push the bar down onto the picture.
        .statusBarHidden(isPad ? !isDocked : !barVisible)
        .persistentSystemOverlays(barVisible ? .automatic : .hidden)
        .onChange(of: session.decodedFrames > 0, initial: true) {
            guard session.decodedFrames > 0, !revealed else { return }
            withAnimation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion)) { revealed = true }
            scheduleHide()
        }
        .onDisappear { hideTask?.cancel() }
        .onChange(of: streamAspect, initial: true) { if let streamAspect { videoAspect = streamAspect } }
        .onChange(of: isDocked) { isDocked ? showControls() : scheduleHide() }
        .sheet(isPresented: $showsMore, onDismiss: {
            if picksFilesNext { picksFiles = true }
            picksFilesNext = false
        }) { sessionOptions }
        .fileImporter(isPresented: $picksFiles, allowedContentTypes: [.item],
                      allowsMultipleSelection: true) { result in
            if case .success(let urls) = result, !urls.isEmpty { session.sendFiles(urls) }
        }
        .onChange(of: session.canSendFiles, initial: true) {
            guard session.canSendFiles, session.filesAfterOpening else { return }
            session.filesAfterOpening = false
            picksFiles = true
        }
        .onChange(of: session.isConnecting) { session.isConnecting ? showControls() : scheduleHide() }
        .animation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion), value: controlsVisible)
        .animation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion), value: session.isConnecting)
        .animation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion), value: isDocked)
        .animation(OynaMotion.pick(OynaMotion.snap, reduceMotion: reduceMotion), value: session.message)
        // The session is dark in both modes: status bar, controls and sheets.
        .preferredColorScheme(.dark)
    }

    // MARK: - Portrait dock

    private static let barHeight: CGFloat = 52
    private static let barGap: CGFloat = 8
    private static let compactWidth: CGFloat = 640

    private var barVisible: Bool { drawing || controlsVisible || isDocked }

    private var isPad: Bool { UIDevice.current.userInterfaceIdiom == .pad }

    /// A phone held upright or an iPad window as narrow as one, by size class:
    /// the keyboard makes the view wider than it is tall without anyone having
    /// turned the phone.
    private var isPhoneShaped: Bool { heightClass == .regular && widthClass == .compact }

    private var isUpright: Bool {
        isPad ? windowSize.height > windowSize.width : isPhoneShaped
    }

    private func isPortrait(_ size: CGSize) -> Bool {
        isPad ? size.height > size.width : isPhoneShaped
    }

    /// Where the bar starts. In a narrow iPad window it would run under the
    /// system's window buttons, so there it goes below them.
    private func barTop(in geometry: GeometryProxy) -> CGFloat {
        guard isPad, geometry.size.width < Self.compactWidth else { return Self.barGap }
        return max(Self.barGap, geometry.containerCornerInsets.topLeading.height - geometry.safeAreaInsets.top)
    }

    private var streamAspect: Double? {
        guard let stream = session.stream, stream.width > 0, stream.height > 0 else { return nil }
        return Double(stream.width) / Double(stream.height)
    }

    /// Docked only while the touches are a trackpad and the remote screen is
    /// wide; a tall remote screen, direct touch and the gamepad use it all.
    private var isDocked: Bool {
        guard isUpright, session.trackpadMode, !session.watchOnly, !session.showsTouchPad, !session.isEditingTouchPad,
              let videoAspect else { return false }
        return videoAspect >= 1.2
    }

    /// The picture's place under the bar, in the full screen's coordinates.
    private func dockedVideo(in geometry: GeometryProxy) -> CGRect? {
        guard isDocked, let videoAspect else { return nil }
        let width = geometry.size.width
        return CGRect(x: 0, y: geometry.safeAreaInsets.top + barTop(in: geometry) + Self.barHeight + Self.barGap,
                      width: width, height: width / videoAspect)
    }

    /// Shows where the trackpad is. The touches belong to the video view
    /// underneath, so this only draws; the key row is the part to press.
    private var trackpadDock: some View {
        VStack(spacing: 12) {
            RoundedRectangle(cornerRadius: 20)
                .fill(.white.opacity(0.06))
                .strokeBorder(.white.opacity(0.12))
                .overlay {
                    if !trackpadUsed {
                        VStack(alignment: .leading, spacing: 10) {
                            Label("Drag to move the pointer", systemImage: "hand.point.up.left")
                            Label("Tap with two fingers to right-click", systemImage: "hand.tap")
                        }
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .minimumScaleFactor(0.5)
                        .padding()
                        .transition(.opacity)
                    }
                }
                .animation(OynaMotion.reduced, value: trackpadUsed)
                .padding(.horizontal, 12)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
            if !showsKeyboard {
                RemoteKeyRow(session: session, modifiers: $dockModifiers)
                    .contentMargins(.horizontal, 12)
                    .tint(.white)
            }
        }
        .padding(.bottom, 8)
        .transition(.opacity)
    }

    // MARK: - Notices

    /// One message at a time under the bar, the most pressing first.
    @ViewBuilder private var notice: some View {
        if session.files.phase != .idle {
            FileTransferRow(transfer: session.files)
        } else if let chip = session.modeChip {
            modeChip(chip)
        } else if session.message != nil {
            messageRow
        } else if let mismatch = session.tierMismatchNotice {
            noticeRow(Text(mismatch), button: "OK") { session.tierMismatchNotice = nil }
        } else if revealed, !isDocked, !onboarding.hasSeenHint("first_session_pill") {
            noticeRow(Text("Tap the handle or use three fingers to show controls."), button: "Got it") {
                onboarding.markHintSeen("first_session_pill")
            }
        } else if revealed, isPad, isUpright, !session.trackpadMode, !session.watchOnly, !session.showsTouchPad,
                  (videoAspect ?? 0) >= 1.2, !onboarding.hasSeenHint("pad_portrait_trackpad") {
            noticeRow(Text("The space below can be a trackpad."), button: "Trackpad") {
                togglePointerMode()
            }
            .onDisappear { onboarding.markHintSeen("pad_portrait_trackpad") }
        }
    }

    @ViewBuilder private var messageRow: some View {
        if let message = session.message {
            noticeRow(Text(verbatim: message), button: "OK", action: session.dismissMessage)
                .lineLimit(4)
                .accessibilityIdentifier("sessionMessage")
                .transition(.opacity)
        }
    }

    private func noticeRow(_ text: Text, button: LocalizedStringKey, action: @escaping () -> Void) -> some View {
        HStack(spacing: 8) {
            text.font(.footnote)
            Button(button, action: action)
                .font(.footnote.weight(.semibold))
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .padding(.leading, 16)
        .padding(.trailing, 8)
        .glassEffect(.regular, in: .rect(cornerRadius: 22))
        .frame(maxWidth: 400)
        .padding(.horizontal, 12)
    }

    private var sessionOptions: some View {
        NavigationStack {
            List {
                if !session.watchOnly {
                    Button("Touch mode", systemImage: "cursorarrow") { controlSheet = .touch }
                        .accessibilityIdentifier("touchMode")
                }
                if session.canSendFiles {
                    Button("Send files", systemImage: "square.and.arrow.up") {
                        picksFilesNext = true
                        showsMore = false
                    }
                    .disabled(session.files.isBusy)
                    .accessibilityIdentifier("sendFilesButton")
                }
                if session.features.clipboard, !session.watchOnly {
                    Button("Clipboard", systemImage: "doc.on.clipboard") { controlSheet = .clipboard }
                }
                if session.features.displays.count > 1, !session.watchOnly {
                    Button("Display", systemImage: "display.2") {
                        controlSheet = .displays
                    }
                }
                if session.features.audio, !session.watchOnly {
                    Menu("Sound", systemImage: "speaker.wave.2") {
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
                qualityMenu
                if session.offersGameMode, !session.watchOnly { modeMenu }
                Button("Gestures", systemImage: "hand.tap") {
                    session.releaseInput()
                    controlSheet = .gestures
                }
                Button {
                    drawing.toggle()
                    controlsVisible = true
                } label: {
                    Label(drawing ? String(localized: "quick.done") : String(localized: "quick.draw"), systemImage: "pencil.tip")
                }
                Button("quick.still", systemImage: "pencil.and.outline") {
                    session.releaseInput()
                    frozenPicture = session.presenter.snapshot.image()
                    controlSheet = .still
                }
                Button("Copy text from picture", systemImage: "text.viewfinder") {
                    session.releaseInput()
                    frozenPicture = session.presenter.snapshot.image()
                    controlSheet = .pictureText
                }
                Button(session.isPaused ? "Resume picture" : "Pause picture",
                       systemImage: session.isPaused ? "play.fill" : "pause.fill") {
                    session.togglePause()
                    showsMore = false
                }
                if DeveloperMode.isOn {
                    Button("Use TCP connection", systemImage: "network") {
                        session.triggerTcpFallback()
                        showsMore = false
                    }
                    Button(showsStats ? "Hide details" : "Show details", systemImage: "chart.xyaxis.line") {
                        showsStats.toggle()
                        showsMore = false
                    }
                }
            }
            .navigationTitle("More")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { showsMore = false } }
            .navigationDestination(item: $controlSheet) { sheet in
                Group {
                    switch sheet {
                    case .still:
                        MarkedStill(image: frozenPicture)
                            .navigationTitle("quick.still")
                            .onDisappear { frozenPicture = nil }
                    case .pictureText:
                        PictureText(image: frozenPicture)
                            .navigationTitle("Copy text from picture")
                            .onDisappear { frozenPicture = nil }
                    case .gestures:
                        List { GestureGuideRows(trackpadMode: session.trackpadMode, watchOnly: session.watchOnly) }
                            .navigationTitle("Gestures")
                    case .clipboard:
                        ClipboardView(session: session)
                    case .touch:
                        ViewerControls(session: session, togglePointerMode: togglePointerMode) {
                            showsMore = false
                            if !voiceOver && !session.isEditingTouchPad { controlsVisible = false }
                        }
                    case .displays:
                        List(session.features.displays) { display in
                            let selected = session.stream?.displayID == display.id
                            Button {
                                if !selected { session.selectDisplay(display.id) }
                                showsMore = false
                            } label: {
                                HStack {
                                    Label(display.name, systemImage: "display")
                                    Spacer()
                                    if selected { Image(systemName: "checkmark").accessibilityHidden(true) }
                                }
                                .contentShape(Rectangle())
                            }
                            .accessibilityLabel(Text(verbatim: display.name))
                            .accessibilityAddTraits(selected ? .isSelected : [])
                        }
                        .navigationTitle("Display")
                        .navigationBarTitleDisplayMode(.inline)
                    }
                }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { Button("Done") { showsMore = false } }
            }
        }
        .presentationBackground(Color(uiColor: .systemGroupedBackground))
        .presentationDetents([.height(540), .large])
        .presentationDragIndicator(.visible)
    }

    private var sessionIdentity: some View {
        // Before the first picture there is nothing to grade yet.
        let opening = !revealed && !session.isConnecting
        return VStack(alignment: .leading, spacing: 1) {
            Text(session.deviceName).font(.subheadline.weight(.semibold))
                .lineLimit(2).minimumScaleFactor(0.85).truncationMode(.middle)
            HStack(spacing: 5) {
                Circle().fill(opening ? .orange : session.qualityColor).frame(width: 7, height: 7)
                Text(opening ? "Connecting…" : session.qualityWord)
                if session.watchOnly {
                    Label("Watch only", systemImage: "eye")
                        .labelIconToTitleSpacing(3)
                        .layoutPriority(1)
                }
            }
            .font(.caption).foregroundStyle(.secondary).lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }

    /// name and quality · keyboard · touch mode · send files (iPad) · more · end (§4)
    private func sessionBar(compact: Bool) -> some View {
        HStack(spacing: 0) {
            sessionIdentity
                .padding(.leading, 18)
                .padding(.trailing, 8)
                .frame(maxWidth: compact ? .infinity : 220, alignment: .leading)
            if session.isEditingTouchPad {
                barButton("Reset layout", "arrow.counterclockwise", id: "resetPadButton") {
                    session.resetTouchLayout()
                }
                barButton("Done editing", "checkmark", id: "editPadButton") {
                    session.setEditingTouchPad(false)
                }
            } else if !session.watchOnly {
                barButton("Keyboard", "keyboard", id: "keyboardButton", isOn: showsKeyboard, action: toggleKeyboard)
                if session.showsTouchPad {
                    barButton("Edit layout", "pencil.tip", id: "editPadButton") {
                        session.setEditingTouchPad(true)
                    }
                } else {
                    barButton(session.trackpadMode ? "Trackpad" : "Direct touch",
                              session.trackpadMode ? "cursorarrow" : "hand.point.up.left",
                              id: "pointerModeButton", action: togglePointerMode)
                }
                if !compact, session.canSendFiles {
                    barButton("Send files", "square.and.arrow.up", id: "sendFilesBarButton") { picksFiles = true }
                        .disabled(session.files.isBusy)
                }
            }
            Button {
                showControls()
                showsKeyboard = false
                controlSheet = nil
                showsMore = true
            } label: {
                Image(systemName: "ellipsis").frame(width: 44, height: 44)
            }
            .accessibilityLabel("More")
            .accessibilityShowsLargeContentViewer { Label("More", systemImage: "ellipsis") }
            Button(role: .destructive, action: session.disconnect) {
                Image(systemName: "xmark")
                    .font(.footnote.weight(.bold))
                    .frame(width: 32, height: 32)
                    .background(.red, in: .circle)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .accessibilityLabel("End session")
            .accessibilityShowsLargeContentViewer { Label("End session", systemImage: "xmark") }
            .accessibilityIdentifier("endSession")
            .padding(.horizontal, 4)
        }
        .foregroundStyle(.white)
        .tint(.white)
        .frame(height: Self.barHeight)
        // The bar has a fixed height, so its text and icons stop growing here;
        // at larger sizes a long press shows each button enlarged instead.
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .glassEffect(.regular.interactive(), in: .capsule)
        .padding(.horizontal, 12)
        .simultaneousGesture(TapGesture().onEnded { hideTask?.cancel() })
    }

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
        return Menu("Picture", systemImage: "slider.horizontal.3") {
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

    /// Desk, Game or Auto. "Auto" is the absence of a pin, so it is an action
    /// of its own rather than a third state.
    private var modeMenu: some View {
        Menu("Game mode", systemImage: session.mode == .game ? "gamecontroller.fill" : "gamecontroller") {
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
        }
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
                        .frame(minHeight: 44)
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

    private func barButton(_ title: LocalizedStringKey, _ symbol: String, id: String, isOn: Bool = false,
                           action: @escaping () -> Void) -> some View {
        Button(action: { action(); scheduleHide() }) {
            Image(systemName: symbol)
                .foregroundStyle(isOn ? Color.oynaAccent : .white)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .accessibilityLabel(title)
        .accessibilityShowsLargeContentViewer { Label(title, systemImage: symbol) }
        .accessibilityAddTraits(isOn ? .isSelected : [])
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
                Text(verbatim: "Audio \(session.metrics.audioPlayedBuffers) played · \(session.metrics.audioDroppedBuffers) dropped\(dropDetails)")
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

    /// Phone portrait, and an iPad window shaped like one, = trackpad under the
    /// picture; phone landscape and tablet = direct touch (F7). A choice the person made wins for this session.
    private func chooseTouchMode() {
        guard !touchModeChosen else { return }
        let wanted = isPhoneShaped
        if session.trackpadMode != wanted {
            session.releaseInput()
            session.trackpadMode = wanted
        }
    }

    private func showControls() {
        // A menu is anchored to this bar. Removing it on a timer also closes
        // the menu, so an explicit reveal lasts until the next remote input.
        hideTask?.cancel()
        controlsVisible = true
    }

    private func scheduleHide() {
        hideTask?.cancel()
        guard revealed, !isDocked, !voiceOver, !showsMore, !session.isConnecting, !session.isEditingTouchPad else { return }
        hideTask = Task { @MainActor in
            do { try await Task.sleep(for: .seconds(2.5)) } catch { return }
            guard revealed, !isDocked, !voiceOver, !showsMore, !session.isConnecting, !session.isEditingTouchPad else { return }
            controlsVisible = false
        }
    }

    private func togglePointerMode() {
        session.releaseInput()
        touchModeChosen = true
        session.trackpadMode.toggle()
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
            Color.black.opacity(0.35).ignoresSafeArea().contentShape(Rectangle())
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
        .task {
            do { try await Task.sleep(for: .seconds(30)) } catch { return }
            longWait = true
        }
    }
}

private struct ShutterReveal: ViewModifier, @MainActor Animatable {
    var open: CGFloat
    var animatableData: CGFloat {
        get { open }
        set { open = newValue }
    }

    func body(content: Content) -> some View {
        content.mask {
            GeometryReader { proxy in
                HStack(spacing: 0) {
                    ForEach([-1, 1], id: \.self) { side in
                        Rectangle().offset(x: CGFloat(side) * open * proxy.size.width / 2)
                    }
                }
            }
            .ignoresSafeArea()
        }
    }
}

struct GestureGuideRows: View {
    let trackpadMode: Bool
    var watchOnly = false

    var body: some View {
        if !watchOnly {
            Label(trackpadMode ? "Drag to move the pointer" : "Tap where you want to click", systemImage: "hand.point.up.left")
            Label("Tap with two fingers to right-click", systemImage: "hand.tap")
        }
        Label("Pinch to zoom", systemImage: "arrow.up.left.and.arrow.down.right")
        if !watchOnly {
            Label("Drag two fingers to scroll or pan while zoomed", systemImage: "arrow.up.and.down")
        }
        Label("Tap with three fingers to show controls", systemImage: "hand.raised")
    }
}
