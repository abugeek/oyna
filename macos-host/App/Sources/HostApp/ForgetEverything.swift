import AppKit
import Foundation
import LocalAuthentication
import OynaHostKit

/// What this app keeps on disk, what it is for, and how to erase all of it.
///
/// Plan 14 D. The list is built from the same paths the app writes, so a new
/// file has to be added here to be visible — and a person can see exactly what
/// leaving this Mac behind would leave behind.
struct StoredItem: Identifiable {
    let name: String
    let location: URL
    let detail: String

    var id: String { location.path }

    var sizeText: String { StoredData.size(of: location) }
}

enum StoredData {
    static var identityDirectory: URL { HostIdentity.defaultDeviceDirectory() }

    static var logDirectory: URL { OynaPaths.logDirectory }

    static var preferencesDomain: String { "oyna.abugeek.macos" }

    static func items() -> [StoredItem] {
        [
            StoredItem(name: "This Mac's identity",
                       location: identityDirectory.appendingPathComponent("identity.sealed"),
                       detail: "The key other devices recognise. Deleting it means every device must pair again."),
            StoredItem(name: "Saved & My Devices",
                       location: identityDirectory.appendingPathComponent("trust.sealed"),
                       detail: "Which devices may connect to this Mac."),
            StoredItem(name: "Host log",
                       location: logDirectory.appendingPathComponent("host.log"),
                       detail: "What this Mac streamed, with peers shown as pseudonyms."),
            StoredItem(name: "Settings",
                       location: URL(fileURLWithPath: "/Library/Preferences/\(preferencesDomain).plist"),
                       detail: "Onboarding state, port, and the start-at-login choice."),
        ].filter { FileManager.default.fileExists(atPath: $0.location.path) }
    }

    /// Size of a file or a folder tree, as a short human string.
    static func size(of url: URL) -> String {
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDirectory) else {
            return "not created yet"
        }
        if !isDirectory.boolValue {
            let bytes = (try? FileManager.default.attributesOfItem(atPath: url.path)[.size] as? Int) ?? 0
            return ByteCountFormatter.string(fromByteCount: Int64(bytes ?? 0), countStyle: .file)
        }
        var total: Int64 = 0
        if let walker = FileManager.default.enumerator(at: url, includingPropertiesForKeys: [.fileSizeKey]) {
            for case let child as URL in walker {
                let size = (try? child.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
                total += Int64(size ?? 0)
            }
        }
        return ByteCountFormatter.string(fromByteCount: total, countStyle: .file)
    }
}

/// Deletes everything this app stores, after the person proves who they are.
///
/// The unlock is the point: an unattended Mac must not be wiped by whoever sits
/// down at it, and the same check protects "forget" on every other platform.
enum ForgetEverything {
    enum Failure: Error, CustomStringConvertible {
        case cancelled
        case locked(String)
        case partial(String)

        var description: String {
            switch self {
            case .cancelled: return "Cancelled"
            case .locked(let reason): return "Unlock failed: \(reason)"
            case .partial(let reason): return "Some items could not be removed: \(reason)"
            }
        }
    }

    /// Stops everything that holds the identity open (the host and the
    /// viewer core). Set by the app delegate; runs after the unlock.
    @MainActor static var beforeErase: (() -> Void)?

    /// Runs the unlock, then erases. Throws `Failure.cancelled` when the person
    /// dismisses the prompt, which is not an error worth an alert.
    @MainActor static func run() throws {
        try unlock()
        beforeErase?()

        var problems: [String] = []
        // The identity goes first: if anything after it fails, the app is
        // already "unpaired" and the rest is just leftovers.
        let identity = StoredData.identityDirectory
        if FileManager.default.fileExists(atPath: identity.path) {
            do {
                try FileManager.default.removeItem(at: identity)
                log("forget: removed identity and trust store")
            } catch {
                problems.append("identity: \(error.localizedDescription)")
            }
        }
        if FileManager.default.fileExists(atPath: StoredData.logDirectory.path) {
            do {
                try FileManager.default.removeItem(at: StoredData.logDirectory)
            } catch {
                problems.append("logs: \(error.localizedDescription)")
            }
        }
        UserDefaults.standard.removePersistentDomain(forName: StoredData.preferencesDomain)

        if !problems.isEmpty {
            throw Failure.partial(problems.joined(separator: "; "))
        }
    }

    /// Opens a fresh copy of Oyna and quits this one, so setup starts again
    /// with a new identity instead of the one still held in memory.
    @MainActor static func relaunch() {
        let path = Bundle.main.bundlePath
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/bin/sh")
        // Wait for this process to exit, then open the app again.
        task.arguments = ["-c", "while kill -0 \(ProcessInfo.processInfo.processIdentifier) 2>/dev/null; do sleep 0.2; done; open \"$0\"", path]
        do {
            try task.run()
        } catch {
            log("forget: could not schedule the relaunch: \(error)")
        }
        NSApp.terminate(nil)
    }

    /// Device-owner authentication: Touch ID, or the login password when the
    /// Mac has no usable biometrics.
    private static func unlock() throws {
        let context = LAContext()
        context.localizedCancelTitle = "Keep My Data"
        var policyError: NSError?
        let reason = "Erase this Mac's Oyna identity, saved devices and logs."
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &policyError) else {
            throw Failure.locked(policyError?.localizedDescription ?? "no authentication available")
        }
        let semaphore = DispatchSemaphore(value: 0)
        var outcome: Result<Void, Error> = .success(())
        context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { success, error in
            if success {
                outcome = .success(())
            } else {
                outcome = .failure(error ?? Failure.locked("authentication failed"))
            }
            semaphore.signal()
        }
        guard semaphore.wait(timeout: .now() + 60) == .success else {
            throw Failure.locked("the prompt timed out")
        }
        if case .failure(let error) = outcome {
            let code = (error as NSError).code
            if code == LAError.userCancel.rawValue || code == LAError.systemCancel.rawValue {
                throw Failure.cancelled
            }
            throw Failure.locked(error.localizedDescription)
        }
    }
}
