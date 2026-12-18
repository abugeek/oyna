import Foundation
import OynaHostKit
import os

/// `oyna-privileged`: the fixed, narrow helper behind plan 02's toggle.
///
/// launchd starts it on demand from
/// `Contents/Library/LaunchDaemons/dev.oyna.hostapp.privileged.plist` (embedded
/// by the app). It does four things and nothing else: install the login-window
/// agent, remove it, answer a ping, and report why a request was refused.
///
/// Every connection is checked with `setCodeSigningRequirement` against the
/// app's designated requirement, so only a validly signed Oyna app can
/// call in; the requirement is applied to every message, not just the first.

private let log = Logger(subsystem: "oyna.abugeek.macos.privileged", category: "daemon")

private func stderrLine(_ message: String) {
    FileHandle.standardError.write(Data("oyna-privileged: \(message)\n".utf8))
}

private var isRoot: Bool { geteuid() == 0 }

private var hostVersion: String {
    Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "unknown"
}

/// The login-window helper next to this one: `Contents/MacOS/oyna-host`.
///
/// The menu-bar app is the GUI; the helper is the CLI host engine
/// (`--print-public-key`, `--login-window`). The daemon picks it itself, so a
/// request cannot name an arbitrary program for launchd to run.
private var helperBinary: URL {
    URL(fileURLWithPath: Bundle.main.executablePath ?? CommandLine.arguments[0])
        .deletingLastPathComponent()
        .appendingPathComponent("oyna-host")
}

private final class Service: NSObject, OynaPrivilegedService {
    private let installer: PrivilegedInstaller

    init(binary: URL) {
        self.installer = PrivilegedInstaller(binary: binary)
    }

    func perform(request data: Data, reply: @escaping (Data?, String?) -> Void) {
        func answer(_ value: PrivilegedReply) {
            do {
                reply(try value.encoded(), nil)
            } catch {
                reply(nil, "could not encode the reply: \(error)")
            }
        }

        guard let request = try? PrivilegedRequest.decoded(from: data) else {
            log.error("undecodable request (\(data.count) bytes)")
            answer(.failed(message: "undecodable request"))
            return
        }

        do {
            switch request {
            case .ping:
                answer(.pong(version: hostVersion))
            case .installLoginWindow(let key, let advertisingKey):
                let installed = try PrivilegedInstaller(binary: helperBinary)
                    .install(hostPublicKey: key, advertisingKey: advertisingKey)
                log.info("installed login-window agent at \(installed.plistPath, privacy: .public)")
                answer(.installed(helperPublicKey: installed.helperPublicKey, plistPath: installed.plistPath))
            case .removeLoginWindow(let forget):
                try installer.remove(forgetIdentity: forget)
                log.info("removed login-window agent (forget: \(forget, privacy: .public))")
                answer(.removed)
            case .setWakeForNetwork(let enabled):
                let now = try EnergyChanger().setWakeForNetwork(enabled)
                log.info("wake for network access is now \(now, privacy: .public)")
                answer(.wakeForNetwork(enabled: now))
            }
        } catch {
            log.error("request failed: \(String(describing: error), privacy: .public)")
            answer(.failed(message: String(describing: error)))
        }
    }
}

final class Listener: NSObject, NSXPCListenerDelegate {
    private let binary: URL

    init(binary: URL) {
        self.binary = binary
    }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        let pid = connection.processIdentifier
        let identifier = CallerCheck.signingIdentifier(processIdentifier: pid) ?? "unsigned"
        guard CallerCheck.isAllowed(processIdentifier: pid) else {
            log.error("refused connection from \(identifier, privacy: .public) (pid \(pid))")
            stderrLine("refused connection from \(identifier) (pid \(pid))")
            return false
        }
        // Applies to every message on this connection, using the peer's audit
        // token; a mismatch invalidates the connection.
        connection.setCodeSigningRequirement(CallerCheck.pinnedRequirement)
        connection.exportedInterface = NSXPCInterface(with: OynaPrivilegedService.self)
        connection.exportedObject = Service(binary: binary)
        connection.resume()
        log.info("accepted \(identifier, privacy: .public) (pid \(pid))")
        return true
    }
}

// MARK: - entry

/// A no-XPC self check, runnable without installing anything:
/// `oyna-privileged --selftest`.
private func selftest() -> Int32 {
    var failures = 0
    func check(_ name: String, _ condition: Bool) {
        print("\(condition ? "ok" : "FAIL")  \(name)")
        if !condition { failures += 1 }
    }
    check("root", isRoot)
    check("caller requirement compiles", CallerCheck.requirement(CallerCheck.pinnedRequirement) != nil)
    check("helper binary exists", FileManager.default.isExecutableFile(atPath: helperBinary.path))
    let request = PrivilegedRequest.installLoginWindow(
        hostPublicKey: Data(repeating: 7, count: 32),
        advertisingKey: Data(repeating: 8, count: 32)
    )
    check("request round-trips", (try? PrivilegedRequest.decoded(from: request.encoded())) == request)
    check("reply round-trips", (try? PrivilegedReply.decoded(from: PrivilegedReply.removed.encoded())) == .removed)
    check("short key is refused", {
        let installer = PrivilegedInstaller(binary: helperBinary)
        return (try? installer.install(
            hostPublicKey: Data(repeating: 1, count: 4),
            advertisingKey: Data(repeating: 2, count: 32)
        )) == nil
    }())
    return failures == 0 ? 0 : 1
}

if CommandLine.arguments.contains("--selftest") {
    exit(selftest())
}

guard isRoot else {
    stderrLine("must run as root; launchd starts it as a system daemon")
    exit(EXIT_FAILURE)
}

log.info("starting \(hostVersion, privacy: .public); helper binary \(helperBinary.path, privacy: .public)")
let listener = NSXPCListener(machServiceName: privilegedServiceName)
let delegate = Listener(binary: helperBinary)
listener.delegate = delegate
listener.resume()
RunLoop.current.run()
