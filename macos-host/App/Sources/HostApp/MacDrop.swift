import AppKit
import OynaDrop
import OynaHostKit
import OynaStreamCore
import SwiftUI
import UniformTypeIdentifiers

/// Drop on this Mac. It runs whether or not the screen is shared.
@MainActor
enum MacDrop {
    /// Nil when this Mac's identity can't be opened; the log says why.
    static let center: DropCenter? = {
        do {
            // This handle stays open beside the host's: the core reads the trust
            // list again whenever another handle has saved it.
            let device = try TrustedDeviceStore.open(HostIdentity.defaultDeviceDirectory())
            let downloads = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask)[0]
            let center = DropCenter(core: device.core, folder: downloads.appendingPathComponent("Oyna", isDirectory: true),
                                    platformWord: "Mac") { _ in L("drop.saved_downloads", "Saved to Downloads") }
            center.onClipboardReceiver = UniversalClipboard.shared.attach
            return center
        } catch {
            log("drop: cannot open this Mac's identity: \(error)")
            return nil
        }
    }()

    static func device(for card: DeviceCard) -> DropDevice? {
        center?.nearby.first { $0.key == card.stored?.publicKey }
    }

    /// The device behind this card, while it can be asked to open this Mac's screen.
    static func screen(for card: DeviceCard) -> DropDevice? {
        center?.ready.first { $0.key == card.stored?.publicKey }
    }

    /// What a photo looks like when it's dragged from Finder, Photos or a browser.
    static let dragged: [UTType] = [.fileURL, .image]

    /// Takes the one photo dragged onto a device, or beside them for the nearest.
    /// Anything else springs back.
    static func take(_ items: [NSItemProvider], for card: DeviceCard?) -> Bool {
        let device = card.flatMap(device(for:))
        guard card == nil ? center?.nearby.isEmpty == false : device != nil,
              items.count == 1, let item = items.first else { return false }
        if item.canLoadObject(ofClass: URL.self), item.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
            _ = item.loadObject(ofClass: URL.self) { file, _ in
                guard let file else { return }
                Task { @MainActor in center?.send(file, to: device) }
            }
            return true
        }
        guard item.hasItemConformingToTypeIdentifier(UTType.image.identifier) else { return false }
        item.loadFileRepresentation(forTypeIdentifier: UTType.image.identifier) { file, _ in
            // The system removes its copy when this returns.
            let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
            guard let file, (try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)) != nil else { return }
            let copy = folder.appendingPathComponent(file.lastPathComponent)
            guard (try? FileManager.default.copyItem(at: file, to: copy)) != nil else { return }
            Task { @MainActor in center?.send(copy, to: device) }
        }
        return true
    }

    static func pickPhoto(for device: DropDevice) {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.image]
        panel.message = LF("drop.choose_photo", "Choose a photo for %@", device.name)
        panel.prompt = L("drop.choose", "Choose")
        NSApp.activate(ignoringOtherApps: true)
        panel.begin { answer in
            MainActor.assumeIsolated {
                guard answer == .OK, let file = panel.url else { return }
                center?.send(file, to: device)
            }
        }
    }
}

/// Shows this Mac's screen on another device: shares it if it isn't yet, and
/// asks the person there.
@MainActor
final class ScreenShowing: ObservableObject {
    /// Who is being asked, until they answer.
    @Published private(set) var asking: String?
    /// Why it didn't open.
    @Published var failure: Failure?
    private var task: Task<Void, Never>?

    struct Failure {
        let title: String
        let detail: String
    }

    func show(_ host: HostModel, on device: DropDevice) {
        guard let center = MacDrop.center, asking == nil else { return }
        let started = !host.isRunning
        if started { host.start() }
        guard host.isRunning, let port = UInt16(host.port) else {
            failure = Failure(title: LF("show.failed", "Couldn't show your screen on %@", device.name), detail: host.sharingLine)
            return
        }
        if host.isPaused { host.resume() }
        asking = device.name
        task = Task {
            let reason = await center.showScreen(on: device, port: port)
            asking = nil
            guard let reason else { return }
            // It was shared only for this.
            if started, host.viewers.isEmpty { host.stop() }
            if reason == .cancelled { return }
            failure = reason == .declined
                ? Failure(title: LF("show.said_no", "%@ said no", device.name), detail: "")
                : Failure(title: LF("show.failed", "Couldn't show your screen on %@", device.name),
                          detail: L("show.failed_detail", "Open Oyna there and try again."))
        }
    }

    func cancel() { task?.cancel() }
}

/// Who may send files to this Mac.
struct ReceivingRow: View {
    @ObservedObject var center: DropCenter

    var body: some View {
        Section {
            Picker(L("drop.receiving", "Receiving"), selection: $center.receives) {
                Text(L("drop.receiving_known", "My Devices and Saved")).tag(true)
                Text(L("drop.receiving_off", "Off")).tag(false)
            }
        } footer: {
            Text(L("drop.receiving_hint", "Files go to Downloads. My Devices send without asking."))
        }
    }
}
