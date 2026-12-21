import SwiftUI

struct ViewerControls: View {
    @Bindable var session: ClientSession
    let togglePointerMode: () -> Void
    let onCommand: () -> Void

    var body: some View {
        List {
            Button("Trackpad mode", systemImage: session.trackpadMode ? "checkmark" : "cursorarrow") {
                togglePointerMode()
                onCommand()
            }
            .accessibilityAddTraits(session.trackpadMode ? .isSelected : [])
            Toggle("Hold left button", isOn: Binding(
                get: { session.dragLock },
                set: { locked in
                    session.dragLock = locked
                    if !locked { session.pointerEnded() }
                }
            ))
            Button("Left click", systemImage: "computermouse") {
                session.click()
                onCommand()
            }
            Button("Right click", systemImage: "computermouse") {
                session.click(button: 2)
                onCommand()
            }
            Button("Scroll up", systemImage: "arrow.up") {
                session.scroll(CGSize(width: 0, height: 120))
                onCommand()
            }
            Button("Scroll down", systemImage: "arrow.down") {
                session.scroll(CGSize(width: 0, height: -120))
                onCommand()
            }
        }
        .navigationTitle("Pointer controls")
        .navigationBarTitleDisplayMode(.inline)
    }
}
