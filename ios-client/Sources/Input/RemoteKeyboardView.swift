import OynaStreamCore
import SwiftUI

struct RemoteKeyboardView: View {
    let session: ClientSession
    @State private var text = ""
    @State private var control = false
    @State private var option = false
    @State private var command = false
    @State private var shift = false
    @FocusState private var isComposing: Bool

    private var modifiers: [UInt32] {
        [(shift, KeySym.shift), (control, KeySym.control), (option, KeySym.option), (command, KeySym.command)]
            .compactMap { $0.0 ? $0.1 : nil }
    }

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
            ScrollView(.horizontal) {
                HStack {
                    // Ctrl, Alt, Cmd and Shift sit in the row, not behind a
                    // menu, and each holds for the next key only, like a
                    // phone keyboard's shift.
                    Toggle("Ctrl", isOn: $control)
                        .accessibilityLabel("Control")
                        .accessibilityHint("Holds for the next key only")
                        .accessibilityIdentifier("controlModifier")
                    Toggle("Alt", isOn: $option).accessibilityLabel("Option")
                        .accessibilityHint("Holds for the next key only")
                    Toggle("Cmd", isOn: $command).accessibilityLabel("Command")
                        .accessibilityHint("Holds for the next key only")
                    Toggle("Shift", isOn: $shift).accessibilityLabel("Shift")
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
            .accessibilityIdentifier("remoteSpecialKeys")
        }
        .padding()
        .background(.bar)
    }

    /// The modifiers apply to one key or one line of text, then let go, so a
    /// forgotten toggle never leaves a key held on the computer.
    private func releaseModifiers() {
        control = false
        option = false
        command = false
        shift = false
    }

    private func sendText() {
        session.sendText(text, modifiers: modifiers)
        text = ""
        releaseModifiers()
        isComposing = false
    }

    private func send(_ keysym: UInt32) {
        session.sendKeys([keysym], modifiers: modifiers)
        releaseModifiers()
    }
}
