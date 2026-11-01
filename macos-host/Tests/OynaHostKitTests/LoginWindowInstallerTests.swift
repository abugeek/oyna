import XCTest
@testable import OynaHostKit

/// Plan 02: the login-window helper is a launchd job and a root-owned identity.
/// Both are easy to get subtly wrong and impossible to debug at a login screen,
/// so the property list and the directory modes are pinned here.
final class LoginWindowInstallerTests: XCTestCase {
    private func temporaryRoot() throws -> URL {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("oyna-loginwindow-\(UUID().uuidString)")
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

    func testPropertyListHasTheKeysLaunchdNeeds() throws {
        let data = LoginWindowInstaller.plist(
            binary: URL(fileURLWithPath: "/Applications/Oyna Host.app/Contents/MacOS/Oyna Host"),
            identityDirectory: URL(fileURLWithPath: "/Library/Application Support/Oyna/loginwindow"),
            logDirectory: URL(fileURLWithPath: "/Library/Logs/Oyna")
        )
        let plist = try XCTUnwrap(
            PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        )
        XCTAssertEqual(plist["Label"] as? String, "dev.oyna.hostapp.loginwindow")
        XCTAssertEqual(plist["LimitLoadToSessionType"] as? String, "LoginWindow")
        XCTAssertEqual(plist["RunAtLoad"] as? Bool, true)
        XCTAssertEqual(plist["KeepAlive"] as? Bool, true)
        XCTAssertEqual(
            plist["ProgramArguments"] as? [String],
            [
                "/Applications/Oyna Host.app/Contents/MacOS/Oyna Host",
                "--login-window",
                "--device-dir",
                "/Library/Application Support/Oyna/loginwindow",
            ]
        )
        XCTAssertEqual(
            plist["StandardOutPath"] as? String,
            "/Library/Logs/Oyna/loginwindow.log"
        )
    }

    func testInstallCreatesTheAgentAndAPrivateIdentityDirectory() throws {
        let root = try temporaryRoot()
        let binary = try fakeBinary(in: root)
        let installer = LoginWindowInstaller(root: root)
        let plist = try installer.install(binary: binary)
        XCTAssertTrue(FileManager.default.fileExists(atPath: plist.path))
        XCTAssertTrue(installer.isInstalled)

        let identity = root.appendingPathComponent("Library/Application Support/Oyna/loginwindow")
        let attributes = try FileManager.default.attributesOfItem(atPath: identity.path)
        XCTAssertEqual(attributes[.posixPermissions] as? Int, 0o700, "only root may read the key")
    }

    func testInstallRefusesAMissingOrNonExecutableBinary() throws {
        let root = try temporaryRoot()
        let installer = LoginWindowInstaller(root: root)
        XCTAssertThrowsError(
            try installer.install(binary: root.appendingPathComponent("nope"))
        )
        let plain = root.appendingPathComponent("plain")
        FileManager.default.createFile(atPath: plain.path, contents: Data())
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: plain.path)
        XCTAssertThrowsError(try installer.install(binary: plain))
    }

    func testRemoveKeepsTheIdentityUnlessAsked() throws {
        let root = try temporaryRoot()
        let binary = try fakeBinary(in: root)
        let installer = LoginWindowInstaller(root: root)
        _ = try installer.install(binary: binary)
        let identity = root.appendingPathComponent("Library/Application Support/Oyna/loginwindow")
        XCTAssertTrue(FileManager.default.fileExists(atPath: identity.path))

        try installer.remove()
        XCTAssertFalse(installer.isInstalled)
        XCTAssertTrue(
            FileManager.default.fileExists(atPath: identity.path),
            "a reinstall keeps the pairing"
        )

        _ = try installer.install(binary: binary)
        try installer.remove(forgetIdentity: true)
        XCTAssertFalse(FileManager.default.fileExists(atPath: identity.path))
    }
}
