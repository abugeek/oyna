import OrchardStreamCore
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
                Menu("Modifiers", systemImage: "command") {
                    Toggle("Ctrl", isOn: $control)
                        .accessibilityLabel("Control modifier")
                        .accessibilityIdentifier("controlModifier")
                    Toggle("Alt", isOn: $option).accessibilityLabel("Option modifier")
                    Toggle("Cmd", isOn: $command).accessibilityLabel("Command modifier")
                    Toggle("Shift", isOn: $shift)
                }
                .labelStyle(.iconOnly)
                .accessibilityValue(modifierNames)
                .accessibilityIdentifier("keyboardModifiers")
            }
            ScrollView(.horizontal) {
                HStack {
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
                .controlSize(.large)
            }
            .accessibilityIdentifier("remoteSpecialKeys")
        }
        .padding()
        .background(.bar)
    }

    private var modifierNames: String {
        let selected = [(control, "Control"), (option, "Option"), (command, "Command"), (shift, "Shift")]
            .compactMap { $0.0 ? $0.1 : nil }
        return selected.isEmpty ? "None selected" : selected.joined(separator: ", ")
    }

    private func sendText() {
        session.sendText(text, modifiers: modifiers)
        text = ""
        isComposing = false
    }

    private func send(_ keysym: UInt32) {
        session.sendKeys([keysym], modifiers: modifiers)
    }
}
