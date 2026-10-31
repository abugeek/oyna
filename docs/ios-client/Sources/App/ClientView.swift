import SwiftUI

struct ClientView: View {
    @Bindable var session: ClientSession
    @State private var showsKeyboard = false
    @State private var showsClipboard = false
    @State private var fullScreen = false
    @State private var showsStats = ProcessInfo.processInfo.arguments.contains("--diagnostics")
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                if session.isConnected {
                    RemoteVideoView(session: session)
                        .overlay {
                            if showsKeyboard {
                                Color.clear
                                    .contentShape(Rectangle())
                                    .onTapGesture { toggleKeyboard() }
                                    .gesture(
                                        DragGesture(minimumDistance: 8).onEnded { _ in
                                            toggleKeyboard()
                                        }
                                    )
                            }
                        }
                    if !fullScreen && !showsKeyboard && verticalSizeClass == .regular {
                        Text(session.status).font(.footnote).foregroundStyle(.secondary).padding(.top)
                    }
                    if showsStats && !fullScreen && !showsKeyboard { StreamStatsView(session: session).padding(.top) }
                    if showsStats && !fullScreen && !showsKeyboard {
                        Text("Display \(session.stream?.displayID ?? 0) · Reconnects \(session.reconnectCount)")
                            .font(.footnote).foregroundStyle(.secondary)
                            .accessibilityIdentifier("sessionDetails")
                    }
                    if showsStats && !fullScreen {
                        Text("Decoded \(session.decodedFrames) frames")
                        .font(.footnote.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("decodedFrames")
                        .padding(.bottom)
                    }
                    if showsStats && session.features.audio && !fullScreen && !showsKeyboard {
                        Text("Audio \(session.metrics.audioPlayedBuffers) played · \(session.metrics.audioDroppedBuffers) dropped")
                            .font(.footnote).foregroundStyle(.secondary)
                            .accessibilityIdentifier("audioBuffers")
                    }
                    if !session.notice.isEmpty && !fullScreen && !showsKeyboard {
                        Text(session.notice).font(.footnote).foregroundStyle(.secondary).padding(.horizontal)
                    }
                } else { ConnectionForm(session: session) }
            }
            .safeAreaBar(edge: .bottom) {
                if showsKeyboard && session.isConnected { RemoteKeyboardView(session: session) }
                if fullScreen && session.isConnected {
                    Button("Show controls", systemImage: "arrow.down.right.and.arrow.up.left", action: toggleFullScreen)
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("showControls")
                }
            }
            .navigationTitle(session.isConnected ? "OrchardPane" : "Your devices")
            .navigationBarTitleDisplayMode(session.isConnected ? .inline : .large)
            .toolbarVisibility(fullScreen && session.isConnected ? .hidden : .visible, for: .navigationBar)
            .toolbarBackground(.background, for: .navigationBar)
            .toolbarBackgroundVisibility(.visible, for: .navigationBar)
            .toolbar {
                if session.isConnected {
                    ToolbarItem(placement: .bottomBar) {
                        Button(session.trackpadMode ? "Trackpad" : "Direct touch", systemImage: session.trackpadMode ? "cursorarrow" : "hand.point.up.left") {
                            session.releaseInput()
                            session.trackpadMode.toggle()
                        }
                        .accessibilityIdentifier("pointerModeButton")
                        .frame(minWidth: 44, minHeight: 44)
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Button("Keyboard", systemImage: "keyboard", action: toggleKeyboard)
                            .frame(minWidth: 44, minHeight: 44)
                            .accessibilityIdentifier("keyboardButton")
                    }
                    ToolbarOverflowMenu {
                        ViewerControls(session: session)
                        Button("Full screen", systemImage: "arrow.up.left.and.arrow.down.right", action: toggleFullScreen)
                        Button(showsStats ? "Hide statistics" : "Show statistics", systemImage: "chart.xyaxis.line") { showsStats.toggle() }
                        if session.features.audio {
                            Button(session.settings.audio ? "Mute host audio" : "Play host audio", systemImage: session.settings.audio ? "speaker.slash" : "speaker.wave.2") {
                                session.setAudio(!session.settings.audio)
                            }
                        }
                        if session.features.clipboard {
                            Button("Clipboard", systemImage: "doc.on.clipboard") { showsClipboard = true }
                        }
                        if session.features.displays.count > 1 {
                            Menu("Display", systemImage: "display.2") {
                                ForEach(session.features.displays) { display in
                                    Button(display.name) { session.selectDisplay(display.id) }
                                }
                            }
                        }
                    }
                }
                if session.isConnected || session.isConnecting {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Disconnect", systemImage: "xmark", action: session.disconnect)
                    }
                }
            }
            .sheet(isPresented: $showsClipboard) { ClipboardView(session: session) }
            .alert("Connection problem", item: $session.errorMessage) { _ in } message: { Text($0) }
        }
    }

    private func toggleKeyboard() { session.releaseInput(); showsKeyboard.toggle() }
    private func toggleFullScreen() { session.releaseInput(); showsKeyboard = false; fullScreen.toggle() }
}
