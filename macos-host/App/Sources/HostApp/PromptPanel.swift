import AppKit
import SwiftUI

/// Something the prompter can run modally and tear down on a timeout.
protocol PromptSurface: AnyObject {
    var promptWindow: NSWindow { get }
    func runPrompt() -> NSApplication.ModalResponse
}

extension NSAlert: PromptSurface {
    var promptWindow: NSWindow { window }
    func runPrompt() -> NSApplication.ModalResponse { runModal() }
}

/// A floating panel above every window that answers with a modal response,
/// so the prompter's timeout and abort rules apply unchanged (§6 "Consent sheet":
/// a floating panel above all windows).
final class PromptPanel: PromptSurface {
    private let panel: NSPanel

    var promptWindow: NSWindow { panel }

    init<Content: View>(title: String, @ViewBuilder content: (@escaping (NSApplication.ModalResponse) -> Void) -> Content) {
        let finish: (NSApplication.ModalResponse) -> Void = { response in
            NSApp.stopModal(withCode: response)
        }
        let host = NSHostingController(rootView: content(finish))
        panel = NSPanel(contentViewController: host)
        panel.title = title
        panel.styleMask = [.titled, .fullSizeContentView]
        panel.titlebarAppearsTransparent = true
        panel.titleVisibility = .hidden
        panel.isMovableByWindowBackground = true
        panel.level = .modalPanel
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.isReleasedWhenClosed = false
        panel.hidesOnDeactivate = false
        panel.standardWindowButton(.closeButton)?.isHidden = true
        panel.standardWindowButton(.miniaturizeButton)?.isHidden = true
        panel.standardWindowButton(.zoomButton)?.isHidden = true
        panel.center()
    }

    func runPrompt() -> NSApplication.ModalResponse {
        panel.makeKeyAndOrderFront(nil)
        let response = NSApp.runModal(for: panel)
        panel.orderOut(nil)
        return response
    }
}

/// F5: someone asks for this Mac's screen.
struct ConsentPrompt: View {
    let peer: String
    let finish: (NSApplication.ModalResponse) -> Void
    @State private var controlOffered = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                OynaMark(size: 32)
                Text(LF("consent.view_request_title", "%@ wants to see your screen", peer))
                    .font(.title2.weight(.semibold))
                    .fixedSize(horizontal: false, vertical: true)
            }
            Label {
                Text(L("consent.warning",
                       "Did someone call or message you asking for this? If you don't know who it is, don't allow it."))
                    .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: "exclamationmark.bubble.fill").foregroundStyle(.orange)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))

            HStack(spacing: 10) {
                if controlOffered {
                    Button(L("consent.allow_control", "Allow Control Too")) {
                        finish(.alertSecondButtonReturn)
                    }
                    .oynaGlassButton()
                    .transition(.opacity)
                }
                Spacer()
                Button(L("consent.refuse", "Don't Allow")) { finish(.alertThirdButtonReturn) }
                    .oynaGlassButton()
                    .keyboardShortcut(.cancelAction)
                Button(L("consent.watch_only", "Allow Viewing")) { finish(.alertFirstButtonReturn) }
                    .oynaProminentButton()
                    .keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)
        }
        .padding(28)
        .frame(width: 500)
        .task {
            do {
                try await Task.sleep(nanoseconds: 10_000_000_000)
            } catch {
                return  // The prompt closed first.
            }
            withAnimation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion)) { controlOffered = true }
        }
        .accessibilityElement(children: .contain)
    }
}

/// Modal response codes used by `HostPairingPrompt` and `AppPrompter`.
enum PairingModalCode {
    static let save = NSApplication.ModalResponse.alertFirstButtonReturn
    static let reject = NSApplication.ModalResponse.alertSecondButtonReturn
    static let once = NSApplication.ModalResponse.alertThirdButtonReturn
    static let mine = NSApplication.ModalResponse(rawValue: 1004)
}

/// Visitor "Save this device" prompt after one-off access.
struct RememberVisitorPrompt: View {
    let peer: String
    let finish: (NSApplication.ModalResponse) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                OynaMark(size: 32)
                Text(LF("visitor.save_title", "Save %@?", peer))
                    .font(.title2.weight(.semibold))
                    .fixedSize(horizontal: false, vertical: true)
            }
            Text(L("visitor.save_body",
                   "Save this device so it can connect again without comparing a code. It is stored in Saved, not My Devices."))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 10) {
                Spacer()
                Button(L("pair_sheet.once", "Just This Once")) {
                    finish(.alertSecondButtonReturn)
                }
                .oynaGlassButton()
                .keyboardShortcut(.cancelAction)
                Button(L("visitor.save_button", "Save this device")) {
                    finish(.alertFirstButtonReturn)
                }
                .oynaProminentButton()
                .keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)
        }
        .padding(28)
        .frame(width: 460)
    }
}

/// The host's half of F2.
struct HostPairingPrompt: View {
    let peer: String
    let digits: String
    let shapes: [UInt8]
    let colors: [UInt8]
    let spoken: String
    let myDevicesCount: Int
    let softCap: Int
    let finish: (NSApplication.ModalResponse) -> Void

    var body: some View {
        VStack(spacing: 16) {
            OynaMark(size: 36)
            VStack(spacing: 6) {
                Text(LF("pairing.title", "Add %@?", peer))
                    .font(.title2.weight(.semibold))
                Text(L("pair_sheet.instructions", "Check that both screens show the same code."))
                    .foregroundStyle(.secondary)
            }
            VStack(spacing: 14) {
                Text(digits)
                    .font(.system(size: 52, weight: .semibold, design: .rounded))
                    .monospacedDigit()
                    .tracking(4)
                    .accessibilityLabel(LF("pair_sheet.code_label", "Code %@", digits))
                EmblemRepresentable(shapes: shapes, colors: colors)
                    .frame(width: 206, height: 44)
                    .accessibilityLabel(spoken)
            }
            .padding(.vertical, 20)
            .padding(.horizontal, 32)
            .oynaGlass(in: RoundedRectangle(cornerRadius: 24, style: .continuous))

            // One question decides the trust level: mine, saved, or this visit only.
            VStack(spacing: 4) {
                Text(LF("pair_sheet.is_yours", "Is %@ your own device?", peer))
                    .font(.headline)
                    .multilineTextAlignment(.center)
                Text(L("pair_sheet.is_yours_hint", "Your own devices share clipboard, files and more."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }

            if myDevicesCount >= softCap {
                Label {
                    Text(LF("pair_sheet.soft_cap_warning",
                            "You already have %d devices in My Devices. Are all of them yours?",
                            softCap))
                        .font(.caption)
                        .fixedSize(horizontal: false, vertical: true)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
            }

            HStack(spacing: 12) {
                Button(L("pair_sheet.no_save", "No, save it")) {
                    NSHapticFeedbackManager.defaultPerformer.perform(.levelChange, performanceTime: .now)
                    finish(PairingModalCode.save)
                }
                .oynaGlassButton()
                Button(L("pair_sheet.yes_mine", "Yes, it's mine")) {
                    NSHapticFeedbackManager.defaultPerformer.perform(.levelChange, performanceTime: .now)
                    finish(PairingModalCode.mine)
                }
                .oynaProminentButton()
                .keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)

            HStack(spacing: 20) {
                Button(L("pair_sheet.once_visit", "Just this visit")) {
                    NSHapticFeedbackManager.defaultPerformer.perform(.levelChange, performanceTime: .now)
                    finish(PairingModalCode.once)
                }
                .buttonStyle(.link)
                .help(L("pair_sheet.once_hint", "Just This Once lets it in for this visit only. Nothing is saved."))
                Button(L("pair_sheet.codes_differ", "The codes don't match")) { finish(PairingModalCode.reject) }
                    .buttonStyle(.link)
                    .keyboardShortcut(.cancelAction)
            }
            .font(.callout)
        }
        .padding(32)
        .frame(width: 540)
    }
}
