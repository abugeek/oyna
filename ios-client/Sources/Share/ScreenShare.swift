import OynaDrop
import OynaStreamCore
import SwiftUI
// The Simulator has none.
#if canImport(ScreenCaptureKit)
import ScreenCaptureKit
#endif

/// Shares this iPhone's or iPad's screen with its other devices. They can only
/// watch: iOS lets no app control another one.
@MainActor
final class ScreenShare: NSObject, ObservableObject {
    static let shared = ScreenShare()
    nonisolated static let port: UInt16 = 5901

    struct Failure {
        let title: String
        let detail: String
    }

    /// Who is watching, or nil while the screen isn't shared.
    @Published private(set) var watchers: [String]?
    /// Who is being asked to open this screen, until they answer.
    @Published private(set) var asking: String?
    /// Why it didn't start or open.
    @Published var failure: Failure?

    #if canImport(ScreenCaptureKit)
    private var running: SharedScreen?
    private var stream: SCStream?
    #endif
    /// Waits for the person's choice in Apple's window, and the first picture.
    private var starting: CheckedContinuation<Bool, Never>?
    private var showing: Task<Void, Never>?
    /// Saved devices the person chose here; one that asks each time gets in.
    private var invited: Set<Data> = []

    var isOn: Bool { watchers != nil }

    /// Shows Apple's window, and shares if the person agrees there. False if
    /// they didn't, or it couldn't start; the reason is then in `failure`.
    @discardableResult
    func start() async -> Bool {
        if isOn { return true }
        guard starting == nil else { return false }
        #if canImport(ScreenCaptureKit)
        let picker = SCContentSharingPicker.shared
        guard picker.isAvailable else {
            failure = Self.couldNotStart
            return false
        }
        var choices = SCContentSharingPickerConfiguration()
        choices.showsMicrophoneControl = false
        choices.showsCameraControl = false
        picker.defaultConfiguration = choices
        picker.add(self)
        picker.isActive = true
        return await withCheckedContinuation {
            starting = $0
            picker.present(using: .display)
        }
        #else
        failure = Self.couldNotStart
        return false
        #endif
    }

    func stop() {
        showing?.cancel()
        end()
    }

    /// Asks `device` to open this screen, sharing it first if it isn't yet.
    func show(on device: DropDevice) {
        guard asking == nil, showing == nil else { return }
        showing = Task {
            defer { showing = nil }
            let wasOn = isOn
            invite(device.key)
            guard await start() else { return }
            asking = device.name
            let reason = await PhoneDrop.center.showScreen(on: device, port: Self.port)
            asking = nil
            guard let reason else { return }
            // It was shared only for this.
            if !wasOn, watchers?.isEmpty == true { end() }
            switch reason {
            case .cancelled: break
            case .declined: failure = Failure(title: String(localized: "\(device.name) said no"), detail: "")
            default:
                failure = Failure(title: String(localized: "Couldn't show your screen on \(device.name)"),
                                  detail: String(localized: "Open Oyna there and try again."))
            }
        }
    }

    func cancelShowing() { showing?.cancel() }

    // MARK: Private

    private static var couldNotStart: Failure {
        Failure(title: String(localized: "Sharing couldn't start"), detail: String(localized: "Try again in a moment."))
    }

    private func invite(_ key: Data) {
        invited.insert(key)
        #if canImport(ScreenCaptureKit)
        running?.invite(invited)
        #endif
    }

    #if canImport(ScreenCaptureKit)
    private func capture(_ filter: SCContentFilter) async {
        guard starting != nil, running == nil else { return }
        let screen = SharedScreen(invited: invited) { [weak self] news in
            Task { @MainActor in self?.heard(news) }
        }
        let stream = SCStream(filter: filter, configuration: SCStreamConfiguration(), delegate: screen)
        running = screen
        self.stream = stream
        do {
            try stream.addStreamOutput(screen, type: .screen, sampleHandlerQueue: screen.queue)
            try await stream.startCapture()
        } catch {
            NSLog("[share] capture: %@", "\(error)")
            fail()
        }
    }

    private func heard(_ news: SharedScreen.News) {
        // Said by one that has ended since.
        guard news.from === running else { return }
        switch news.what {
        case .started:
            watchers = []
            answer(true)
        case .watched(let names): if isOn { watchers = names }
        case .stopped: end()
        case .failed: fail()
        }
    }

    private func fail() {
        let hadStarted = isOn
        end()
        if !hadStarted { failure = Self.couldNotStart }
    }
    #endif

    private func end() {
        watchers = nil
        invited = []
        #if canImport(ScreenCaptureKit)
        let (stream, screen) = (stream, running)
        self.stream = nil
        running = nil
        screen?.stop()
        Task {
            // Already stopped when the person did it from the status bar.
            try? await stream?.stopCapture()
        }
        SCContentSharingPicker.shared.isActive = false
        #endif
        answer(false)
    }

    private func answer(_ started: Bool) {
        starting?.resume(returning: started)
        starting = nil
    }
}

#if canImport(ScreenCaptureKit)
extension ScreenShare: SCContentSharingPickerObserver {
    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter,
                                          for stream: SCStream?) {
        nonisolated(unsafe) let filter = filter
        Task { @MainActor in await capture(filter) }
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        Task { @MainActor in if !isOn { end() } }
    }

    nonisolated func contentSharingPickerStartDidFailWithError(_ error: any Error) {
        NSLog("[share] picker: %@", "\(error)")
        Task { @MainActor in if !isOn { fail() } }
    }
}
#endif

/// "Asking …" and why it didn't open. Once, over whichever page is in front.
struct ScreenShareAlerts: ViewModifier {
    @ObservedObject private var share = ScreenShare.shared

    func body(content: Content) -> some View {
        content
            .alert("Asking \(share.asking ?? "")…", isPresented: Binding(
                get: { share.asking != nil },
                set: { if !$0 { share.cancelShowing() } }
            )) {
                Button("Cancel", role: .cancel) { share.cancelShowing() }
            } message: {
                Text("Accept it there to see this screen.")
            }
            .alert(share.failure?.title ?? "", isPresented: Binding(
                get: { share.failure != nil },
                set: { if !$0 { share.failure = nil } }
            )) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(share.failure?.detail ?? "")
            }
    }
}
