import OynaStreamCore
import SwiftUI

struct RemoteKeyboardView: View {
    let session: ClientSession
    @State private var text = ""
    @State private var modifiers = KeyModifiers()
    @FocusState private var isComposing: Bool

    var body: some View {
        VStack {
            HStack {
                TextField("Text to send", text: $text)
                    .focused($isComposing)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.send)
                    .onSubmit(sendText)
                    .accessibilityIdentifier("remoteText")
                Button("Send", systemImage: "paperplane", action: sendText)
                    .disabled(text.isEmpty)
                    .accessibilityIdentifier("sendTextButton")
            }
            RemoteKeyRow(session: session, modifiers: $modifiers)
        }
        .padding()
        .background(.bar)
    }

    private func sendText() {
        session.sendText(text, modifiers: modifiers.keysyms)
        text = ""
        modifiers = KeyModifiers()
        isComposing = false
    }
}

/// Ctrl, Alt, Cmd and Shift held for the next key or line of text.
struct KeyModifiers {
    var control = false
    var option = false
    var command = false
    var shift = false

    var keysyms: [UInt32] {
        [(shift, KeySym.shift), (control, KeySym.control), (option, KeySym.option), (command, KeySym.command)]
            .compactMap { $0.0 ? $0.1 : nil }
    }
}

/// The keys a phone keyboard lacks: above the keyboard while typing, and under
/// the trackpad in portrait.
struct RemoteKeyRow: View {
    let session: ClientSession
    @Binding var modifiers: KeyModifiers

    var body: some View {
        ScrollView(.horizontal) {
            HStack {
                // Ctrl, Alt, Cmd and Shift sit in the row, not behind a
                // menu, and each holds for the next key only, like a
                // phone keyboard's shift.
                Toggle("Ctrl", isOn: $modifiers.control)
                    .accessibilityLabel("Control")
                    .accessibilityHint("Holds for the next key only")
                    .accessibilityIdentifier("controlModifier")
                Toggle("Alt", isOn: $modifiers.option).accessibilityLabel("Option")
                    .accessibilityHint("Holds for the next key only")
                Toggle("Cmd", isOn: $modifiers.command).accessibilityLabel("Command")
                    .accessibilityHint("Holds for the next key only")
                Toggle("Shift", isOn: $modifiers.shift).accessibilityLabel("Shift")
                    .accessibilityHint("Holds for the next key only")
                Divider().frame(height: 28)
                Button("Esc") { send(KeySym.escape) }.accessibilityIdentifier("remoteEscape")
                Button("Tab") { send(KeySym.tab) }.accessibilityIdentifier("remoteTab")
                Button("Backspace", systemImage: "delete.left") { send(KeySym.backspace) }
                Button("Enter", systemImage: "return") { send(KeySym.enter) }
                Button("Left", systemImage: "arrow.left") { send(KeySym.left) }
                Button("Up", systemImage: "arrow.up") { send(KeySym.up) }
                Button("Down", systemImage: "arrow.down") { send(KeySym.down) }
                Button("Right", systemImage: "arrow.right") { send(KeySym.right) }
            }
            .buttonStyle(.bordered)
            .toggleStyle(.button)
            .controlSize(.large)
        }
        .scrollIndicators(.hidden)
        .accessibilityIdentifier("remoteSpecialKeys")
    }

    /// The modifiers apply to one key, then let go, so a forgotten toggle
    /// never leaves a key held on the computer.
    private func send(_ keysym: UInt32) {
        session.sendKeys([keysym], modifiers: modifiers.keysyms)
        modifiers = KeyModifiers()
    }
}
