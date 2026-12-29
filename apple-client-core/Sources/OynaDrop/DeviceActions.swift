import OynaStreamCore
import SwiftUI
#if os(iOS)
import UIKit
import AVFoundation
#else
import AppKit
#endif

public struct DeviceActions: View {
    @ObservedObject var center: DropCenter
    let device: DropDevice
    public init(center: DropCenter, device: DropDevice) {
        self.center = center
        self.device = device
    }

    public var body: some View {
        if !choices.isEmpty {
            Menu(NSLocalizedString("quick.quick", comment: "")) {
                ForEach(choices, id: \.self) { code in
                    Button(NSLocalizedString("quick.a\(code)", comment: "")) {
                        Task { @MainActor in await center.ask(device, code: code) }
                    }
                }
            }
        }
    }

    private var choices: [UInt8] {
        var codes: [UInt8] = switch device.platform {
        case .windows: Array(1...11)
        case .macOs: Array(2...11)
        case .android: Array(1...8)
        default: []
        }
        #if os(macOS)
        if device.platform == .android || device.platform == .ios { codes.append(12) }
        #endif
        return codes
    }
}

@MainActor
enum ActionPrompt {
    static func show(title: String, detail: String, button: String? = nil,
                     completion: @escaping @MainActor (Bool) -> Void) {
        #if os(macOS)
        let panel = NSAlert()
        panel.messageText = title
        panel.informativeText = detail
        if let button {
            panel.addButton(withTitle: say("quick.cancel"))
            panel.addButton(withTitle: button)
        } else { panel.addButton(withTitle: "OK") }
        NSApp.activate(ignoringOtherApps: true)
        completion(panel.runModal() == .alertSecondButtonReturn)
        #else
        guard let presenter = top else { completion(false); return }
        let alert = UIAlertController(title: title, message: detail, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: button == nil ? "OK" : say("quick.cancel"), style: .cancel) { _ in completion(false) })
        if let button {
            alert.addAction(UIAlertAction(title: button, style: .default) { [weak alert] _ in
                // Wait for UIKit to finish dismissing the alert before presenting the camera.
                Task { @MainActor in
                    for _ in 0..<20 where alert?.presentingViewController != nil {
                        try? await Task.sleep(for: .milliseconds(50))
                    }
                    completion(top != nil)
                }
            })
        }
        presenter.present(alert, animated: true)
        #endif
    }

    #if os(iOS)
    static var top: UIViewController? {
        guard UIApplication.shared.isProtectedDataAvailable, UIApplication.shared.applicationState == .active,
              let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
                .first(where: { $0.activationState == .foregroundActive }) else { return nil }
        var controller = scene.keyWindow?.rootViewController
        while let child = controller?.presentedViewController { controller = child }
        return controller is UIAlertController ? nil : controller
    }
    #else
    // No text from the network is ever part of a script.
    static func execute(_ code: UInt8) -> Bool {
        let script: String
        switch code {
        case 2: script = "set volume with output muted"
        case 3: script = "set volume without output muted"
        case 4...6: script = "set volume output volume \((Int(code) - 3) * 25)"
        case 7: script = "tell application \"Music\" to play"
        case 8: script = "tell application \"Music\" to pause"
        case 9: script = "tell application \"System Events\" to sleep"
        case 10: script = "tell application \"System Events\" to restart"
        case 11: script = "tell application \"System Events\" to shut down"
        default: return false
        }
        guard let command = NSAppleScript(source: script) else { return false }
        var error: NSDictionary?
        command.executeAndReturnError(&error)
        return error == nil
    }
    #endif
}

#if os(iOS)
@MainActor
final class RequestedPhoto: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
    private let target: DropDevice
    private weak var center: DropCenter?
    private let deadline = ContinuousClock.now.advanced(by: .seconds(120))
    init(target: DropDevice, center: DropCenter) {
        self.target = target
        self.center = center
    }

    func start() -> Bool {
        let permission = AVCaptureDevice.authorizationStatus(for: .video)
        guard permission == .authorized || permission == .notDetermined,
              let presenter = ActionPrompt.top, UIImagePickerController.isSourceTypeAvailable(.camera) else { return false }
        let camera = UIImagePickerController()
        camera.sourceType = .camera
        camera.mediaTypes = ["public.image"]
        camera.delegate = self
        camera.modalPresentationStyle = .fullScreen
        presenter.present(camera, animated: true)
        return true
    }

    func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
        picker.dismiss(animated: true)
        center?.camera = nil
    }

    func imagePickerController(_ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
        let photo = info[.originalImage] as? UIImage
        picker.dismiss(animated: true) { [self] in
            guard let photo, let center else { self.center?.camera = nil; return }
            ActionPrompt.show(title: say("quick.send", target.name), detail: "", button: say("quick.accept")) { [self] yes in
                defer { center.camera = nil }
                guard yes, ContinuousClock.now < deadline, center.nearby.contains(target) else { return }
                // Re-render pixels so GPS, EXIF and the source thumbnail are discarded.
                let format = UIGraphicsImageRendererFormat()
                format.scale = 1
                let pixels = UIGraphicsImageRenderer(size: photo.size, format: format)
                    .jpegData(withCompressionQuality: 0.92) { _ in photo.draw(at: .zero) }
                let file = FileManager.default.temporaryDirectory.appendingPathComponent("Oyna-camera-\(UUID().uuidString).jpg")
                do {
                    try pixels.write(to: file, options: [.atomic, .completeFileProtection])
                    center.send(file, to: target)
                } catch { ActionPrompt.show(title: say("quick.no"), detail: target.name) { _ in } }
            }
        }
    }
}
#endif
