import OynaStreamCore
import OynaDrop
import SwiftUI

struct RemoteVideoView: View {
    let session: ClientSession
    /// Where the picture sits when it is docked above the trackpad (a
    /// screen held upright); nil fills the view. Touches count on the whole view either way.
    var dock: CGRect?
    var drawing = false
    var onThreeFingerTap: () -> Void = {}
    var onInput: () -> Void = {}
    @FocusState private var hasKeyboardFocus: Bool
    @State private var interaction = RemoteInteraction()

    var body: some View {
        GeometryReader { geometry in
            let box = dock ?? CGRect(origin: .zero, size: geometry.size)
            VideoSurface(presenter: session.presenter)
                .scaleEffect(interaction.viewport.scale)
                .offset(interaction.viewport.pan)
                .frame(width: box.width, height: box.height)
                .clipped()
                .padding(.top, box.minY)
                .frame(width: geometry.size.width, height: geometry.size.height, alignment: .top)
                .contentShape(.rect)
                .gesture(SpatialEventGesture()
                    .onChanged { events in
                        onInput()
                        hasKeyboardFocus = true
                        interaction.handle(events, session: session, bounds: box.size)
                    }
                    .onEnded { events in interaction.handle(events, session: session, bounds: box.size) })
                .gesture(SecondaryClickGesture { location in
                    interaction.secondaryClick(at: CGPoint(x: location.x, y: location.y - box.minY), session: session, bounds: box.size)
                })
                .onContinuousHover(coordinateSpace: .local) { phase in
                    if case .active(let location) = phase {
                        interaction.hover(at: CGPoint(x: location.x, y: location.y - box.minY), session: session, bounds: box.size)
                    }
                }
                .focusable()
                .focused($hasKeyboardFocus)
                .onChange(of: hasKeyboardFocus) { if !hasKeyboardFocus { interaction.cancel(session: session) } }
                .onKeyPress(phases: [.down, .up, .repeat], action: keyPressed)
                .accessibilityElement()
                .accessibilityLabel("Remote display")
                .accessibilityHint(session.watchOnly ? "You can watch this screen, but not control it." : "Tap to click, tap with two fingers to right-click, drag to move the remote pointer. A mouse, trackpad or Apple Pencil works directly. Use Keyboard to type text.")
                .accessibilityIdentifier("remoteDisplay")
                .accessibilityActions {
                    if !session.watchOnly {
                        Button("Left click") { session.click() }
                        Button("Right click") { session.click(button: 2) }
                        Button("Scroll up") { session.scroll(CGSize(width: 0, height: 120)) }
                        Button("Scroll down") { session.scroll(CGSize(width: 0, height: -120)) }
                    }
                }
                .accessibilityAction(named: Text("Reset zoom"), interaction.resetZoom)
                .overlay { pressRing }
                .allowsHitTesting(!drawing)
                .overlay {
                    if drawing {
                        MarkCanvas { kind, location, _ in
                            let local = CGPoint(x: location.x - box.minX, y: location.y - box.minY)
                            session.drawMark(kind, at: interaction.viewport.unproject(local, bounds: box.size), in: box.size)
                        }
                        .onAppear { interaction.cancel(session: session) }
                    }
                }
                .overlay(alignment: .topLeading) {
                    if !drawing && interaction.viewport.scale > 1.02 {
                        Button("Reset zoom", systemImage: "arrow.counterclockwise", action: interaction.resetZoom)
                            .buttonStyle(.borderedProminent)
                            .padding()
                            .padding(.top, box.minY)
                    }
                }
        }
        .background(.black)
        .onChange(of: dock) { interaction.resetZoom() }
        .onAppear { interaction.onThreeFingerTap = onThreeFingerTap }
        .onDisappear { interaction.cancel(session: session) }
    }

    /// A ring that grows and fades where a tap clicked; a right-click is tinted.
    @ViewBuilder private var pressRing: some View {
        if !session.watchOnly, let ring = interaction.ring {
            PressRingView(secondary: ring.secondary)
                .position(ring.location)
                .id(ring.id)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
                .task(id: ring.id) {
                    try? await Task.sleep(for: .milliseconds(450))
                    if interaction.ring?.id == ring.id { interaction.ring = nil }
                }
        }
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

private struct PressRingView: View {
    let secondary: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var grown = false

    var body: some View {
        Circle()
            .strokeBorder(secondary ? Color.accentColor : .white, lineWidth: 2)
            .background(Circle().fill((secondary ? Color.accentColor : .white).opacity(0.18)))
            .frame(width: 36, height: 36)
            .scaleEffect(grown || reduceMotion ? 1.25 : 0.6)
            .opacity(grown ? 0 : 0.9)
            .shadow(color: .black.opacity(0.35), radius: 3)
            .onAppear {
                withAnimation(.easeOut(duration: reduceMotion ? 0.2 : 0.4)) { grown = true }
            }
    }
}
