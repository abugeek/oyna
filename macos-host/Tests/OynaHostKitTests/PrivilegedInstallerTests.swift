import XCTest
@testable import OynaHostKit

/// Plan 02 M2: the privileged daemon's wire and its install/remove logic.
/// The daemon itself only adds the XPC listener and the caller check; what it
/// can do is all here, and all of it is testable without root.
final class PrivilegedInstallerTests: XCTestCase {
    private final class Runner: CommandRunning {
        let output: String
        var calls: [[String]] = []

        init(_ output: String) {
            self.output = output
        }

        func run(_ binary: URL, _ arguments: [String]) throws -> String {
            calls.append(arguments)
            return output
        }
    }

    private func temporaryRoot() throws -> URL {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("oyna-privileged-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return root
    }

    private func fakeBinary(in root: URL) throws -> URL {
        let binary = root.appendingPathComponent("Applications/Oyna Host.app/Contents/MacOS/Oyna Host")
        try FileManager.default.createDirectory(
            at: binary.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        FileManager.default.createFile(atPath: binary.path, contents: Data("#!/bin/sh\n".utf8))
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: binary.path)
        return binary
    }

    private var helperHex: String { String(repeating: "ab", count: 32) }

    func testRequestAndReplyRoundTrip() throws {
        let request = PrivilegedRequest.installLoginWindow(
            hostPublicKey: Data(repeating: 3, count: 32),
            advertisingKey: Data(repeating: 4, count: 32)
        )
        XCTAssertEqual(try PrivilegedRequest.decoded(from: request.encoded()), request)

        let remove = PrivilegedRequest.removeLoginWindow(forgetIdentity: true)
        XCTAssertEqual(try PrivilegedRequest.decoded(from: remove.encoded()), remove)
        XCTAssertEqual(try PrivilegedRequest.decoded(from: PrivilegedRequest.ping.encoded()), .ping)

        let installed = PrivilegedReply.installed(
            helperPublicKey: Data(repeating: 9, count: 32),
            plistPath: "/Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist"
        )
        XCTAssertEqual(try PrivilegedReply.decoded(from: installed.encoded()), installed)
        XCTAssertEqual(try PrivilegedReply.decoded(from: PrivilegedReply.removed.encoded()), .removed)
        XCTAssertEqual(
            try PrivilegedReply.decoded(from: PrivilegedReply.failed(message: "no").encoded()),
            .failed(message: "no")
        )
    }

    func testInstallCreatesTheIdentityThenTheAgent() throws {
        let root = try temporaryRoot()
        let binary = try fakeBinary(in: root)
        let runner = Runner(helperHex)
        let installer = PrivilegedInstaller(root: root, binary: binary, runner: runner)
        let installed = try installer.install(
            hostPublicKey: Data(repeating: 3, count: 32),
            advertisingKey: Data(repeating: 4, count: 32)
        )
        XCTAssertEqual(runner.calls.count, 2)
        XCTAssertTrue(
            runner.calls[0].contains("--import-advertising-key"),
            "the shared key goes in before the identity is created"
        )
        XCTAssertEqual(runner.calls[0].last, String(repeating: "04", count: 32))
        XCTAssertTrue(runner.calls[1].contains("--print-public-key"))

        XCTAssertEqual(installed.helperPublicKey, Data(repeating: 0xab, count: 32))
        XCTAssertEqual(
            installed.plistPath,
            root.appendingPathComponent("Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist").path
        )
        XCTAssertTrue(FileManager.default.fileExists(atPath: installed.plistPath))

        let identity = root.appendingPathComponent("Library/Application Support/Oyna/loginwindow")
        let attributes = try FileManager.default.attributesOfItem(atPath: identity.path)
        XCTAssertEqual(attributes[.posixPermissions] as? Int, 0o700)

        // The daemon records whose key may pair the helper; the Rust-side
        // `add_local_sibling` step reads this file.
        let sibling = identity.appendingPathComponent("sibling-host.key")
        XCTAssertEqual(try Data(contentsOf: sibling).count, 32)
        let siblingAttributes = try FileManager.default.attributesOfItem(atPath: sibling.path)
        XCTAssertEqual(siblingAttributes[.posixPermissions] as? Int, 0o600)
    }

    func testInstallRefusesWhatItMust() throws {
        let root = try temporaryRoot()
        let binary = try fakeBinary(in: root)

        XCTAssertThrowsError(
            try PrivilegedInstaller(root: root, binary: binary, runner: Runner(helperHex))
                .install(
                    hostPublicKey: Data(repeating: 1, count: 31),
                    advertisingKey: Data(repeating: 2, count: 32)
                )
        ) { error in
            XCTAssertEqual(error as? PrivilegedError, .badHostKey(31))
        }
        XCTAssertThrowsError(
            try PrivilegedInstaller(root: root, binary: binary, runner: Runner(helperHex))
                .install(
                    hostPublicKey: Data(repeating: 1, count: 32),
                    advertisingKey: Data(repeating: 2, count: 16)
                )
        ) { error in
            XCTAssertEqual(error as? PrivilegedError, .badAdvertisingKey(16))
        }

        let outside = root.appendingPathComponent("Applications/elsewhere/evil")
        try FileManager.default.createDirectory(at: outside.deletingLastPathComponent(), withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: outside.path, contents: Data())
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: outside.path)
        XCTAssertThrowsError(
            try PrivilegedInstaller(root: root, binary: outside, runner: Runner(helperHex))
                .install(
                    hostPublicKey: Data(repeating: 1, count: 32),
                    advertisingKey: Data(repeating: 2, count: 32)
                )
        ) { error in
            guard case .binaryOutsideBundle = error as? PrivilegedError else {
                return XCTFail("expected binaryOutsideBundle, got \(error)")
            }
        }

        // A helper that echoes the app's own key must not be paired with it.
        XCTAssertThrowsError(
            try PrivilegedInstaller(root: root, binary: binary, runner: Runner(String(repeating: "01", count: 32)))
                .install(
                    hostPublicKey: Data(repeating: 1, count: 32),
                    advertisingKey: Data(repeating: 2, count: 32)
                )
        ) { error in
            XCTAssertEqual(error as? PrivilegedError, .helperIsTheApp)
        }
    }

    func testRemoveKeepsTheIdentityUnlessAsked() throws {
        let root = try temporaryRoot()
        let binary = try fakeBinary(in: root)
        let installer = PrivilegedInstaller(root: root, binary: binary, runner: Runner(helperHex))
        _ = try installer.install(
            hostPublicKey: Data(repeating: 3, count: 32),
            advertisingKey: Data(repeating: 4, count: 32)
        )
        let identity = root.appendingPathComponent("Library/Application Support/Oyna/loginwindow")
        XCTAssertTrue(FileManager.default.fileExists(atPath: identity.path))

        try installer.remove(forgetIdentity: false)
        XCTAssertTrue(FileManager.default.fileExists(atPath: identity.path))
        XCTAssertFalse(LoginWindowInstaller(root: root).isInstalled)

        try installer.remove(forgetIdentity: true)
        XCTAssertFalse(FileManager.default.fileExists(atPath: identity.path))
    }

    func testPublicKeyParsingRefusesRubbish() throws {
        XCTAssertEqual(
            try PrivilegedInstaller.publicKey(fromHex: helperHex + "\n"),
            Data(repeating: 0xab, count: 32)
        )
        XCTAssertThrowsError(try PrivilegedInstaller.publicKey(fromHex: "zz"))
        XCTAssertThrowsError(try PrivilegedInstaller.publicKey(fromHex: String(repeating: "a", count: 63)))
    }

    func testCallerRequirementIsCompiledAndOurOwnProcessIsRefused() {
        XCTAssertNotNil(CallerCheck.requirement(CallerCheck.requirement))
        XCTAssertNil(CallerCheck.requirement("this is not a requirement"))
        // The test bundle is not signed as dev.oyna.hostapp, so the real check
        // must refuse it. This is the negative half; the positive half needs
        // the signed app and is covered by the daemon when it runs.
        XCTAssertFalse(CallerCheck.isAllowed(processIdentifier: getpid()))
    }
}
