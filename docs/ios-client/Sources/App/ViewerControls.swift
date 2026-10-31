import SwiftUI

struct ViewerControls: View {
    @Bindable var session: ClientSession

    var body: some View {
        Menu("Pointer controls", systemImage: "cursorarrow") {
            Toggle("Trackpad mode", isOn: $session.trackpadMode)
                .onChange(of: session.trackpadMode) { session.releaseInput() }
            Toggle("Hold left button", isOn: $session.dragLock)
                .onChange(of: session.dragLock) { if !session.dragLock { session.pointerEnded() } }
            Button("Left click") { session.click() }
            Button("Right click") { session.click(button: 2) }
            Button("Scroll up") { session.scroll(CGSize(width: 0, height: 120)) }
            Button("Scroll down") { session.scroll(CGSize(width: 0, height: -120)) }
        }
        .accessibilityIdentifier("pointerControls")
    }
}
