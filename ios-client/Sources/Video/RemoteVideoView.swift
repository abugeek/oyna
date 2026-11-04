import OynaStreamCore
import SwiftUI

struct RemoteVideoView: View {
    let session: ClientSession
    var onThreeFingerTap: () -> Void = {}
    @FocusState private var hasKeyboardFocus: Bool
    @State private var interaction = RemoteInteraction()

    var body: some View {
        GeometryReader { geometry in
            VideoSurface(presenter: session.presenter)
                .scaleEffect(interaction.viewport.scale)
                .offset(interaction.viewport.pan)
                .frame(width: geometry.size.width, height: geometry.size.height)
                .clipped()
                .contentShape(.rect)
                .gesture(SpatialEventGesture()
                    .onChanged { events in
                        hasKeyboardFocus = true
                        interaction.handle(events, session: session, bounds: geometry.size)
                    }
                    .onEnded { events in interaction.handle(events, session: session, bounds: geometry.size) })
                .focusable()
                .focused($hasKeyboardFocus)
                .onChange(of: hasKeyboardFocus) { if !hasKeyboardFocus { interaction.cancel(session: session) } }
                .onKeyPress(phases: [.down, .up, .repeat], action: keyPressed)
                .accessibilityElement()
                .accessibilityLabel("Remote display")
                .accessibilityHint("Touch to click, drag to move the remote pointer. Use Keyboard to type text.")
                .accessibilityIdentifier("remoteDisplay")
                .accessibilityAction(named: Text("Left click")) { session.click() }
                .accessibilityAction(named: Text("Right click")) { session.click(button: 2) }
                .accessibilityAction(named: Text("Scroll up")) { session.scroll(CGSize(width: 0, height: 120)) }
                .accessibilityAction(named: Text("Scroll down")) { session.scroll(CGSize(width: 0, height: -120)) }
                .accessibilityAction(named: Text("Reset zoom"), interaction.resetZoom)
                .overlay(alignment: .topLeading) {
                    if interaction.viewport.scale > 1.02 {
                        Button("Reset zoom", systemImage: "arrow.counterclockwise", action: interaction.resetZoom)
                            .buttonStyle(.borderedProminent)
                            .padding()
                    }
                }
        }
        .background(.black)
        .onAppear { interaction.onThreeFingerTap = onThreeFingerTap }
        .onDisappear { interaction.cancel(session: session) }
    }

    private func keyPressed(_ press: KeyPress) -> KeyPress.Result {
        let key: UInt32?
        switch press.key {
        case .leftArrow: key = KeySym.left
        case .rightArrow: key = KeySym.right
        case .upArrow: key = KeySym.up
        case .downArrow: key = KeySym.down
        case .escape: key = KeySym.escape
        case .delete: key = KeySym.backspace
        case .return: key = KeySym.enter
        case .tab: key = KeySym.tab
        default: key = KeySym.text(press.characters).first
        }
        guard let key else { return .ignored }
        var modifiers: Set<UInt32> = []
        if press.modifiers.contains(.shift) { modifiers.insert(KeySym.shift) }
        if press.modifiers.contains(.control) { modifiers.insert(KeySym.control) }
        if press.modifiers.contains(.option) { modifiers.insert(KeySym.option) }
        if press.modifiers.contains(.command) { modifiers.insert(KeySym.command) }
        session.hardwareKey(key, identity: String(press.key.character).lowercased(),
                            down: press.phase != .up, modifiers: modifiers)
        return .handled
    }
}
