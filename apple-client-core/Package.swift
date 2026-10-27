// swift-tools-version: 6.3
import Foundation
import PackageDescription

// The pairing v2 PAKE and key schedule live in the Rust core so Swift, Kotlin and
// Rust cannot drift. `Package.swift` links its static library exactly as
// `macos-host/Package.swift` links liborchardpane_transport: an absolute -L path,
// because SwiftPM has no notion of a Cargo build directory.
//
// `#file` arrives in different shapes depending on how SwiftPM was invoked, so
// find the repository root by walking up to the Cargo workspace instead of
// assuming a fixed depth.
func repositoryRoot(from file: String) -> URL {
    var url = URL(fileURLWithPath: file).deletingLastPathComponent()
    for _ in 0..<4 {
        if FileManager.default.fileExists(atPath: url.appendingPathComponent("Cargo.toml").path) {
            return url
        }
        url.deleteLastPathComponent()
    }
    return url
}

let repositoryRootURL = repositoryRoot(from: #file)

/// Where `liborchardpane_pairing.a` was built.
///
/// Defaults to the macOS release output. Cross builds (the iOS app) point this
/// at the device or simulator archive, e.g.
/// `docs/ios-client/.build/transport/iphoneos`.
let pairingLibraryDirectory = ProcessInfo.processInfo.environment["ORCHARDPANE_PAIRING_LIB"]
    ?? repositoryRootURL.appendingPathComponent("target/release").path

let package = Package(
    name: "OrchardStreamCore",
    platforms: [.macOS(.v13), .iOS("27.0")],
    products: [
        .library(name: "OrchardStreamCore", targets: ["OrchardStreamCore"]),
        // Pairing-only harness for scripts/pairing-interop.py. Not shipped.
        .executable(name: "pairing-interop", targets: ["PairingInterop"]),
    ],
    targets: [
        // Header-only module for crates/pairing/include/pairing_v2.h.
        .systemLibrary(name: "COrchardPairing", path: "Sources/COrchardPairing"),
        .target(
            name: "OrchardStreamCore",
            dependencies: ["COrchardPairing"],
            linkerSettings: [
                .unsafeFlags(["-L", pairingLibraryDirectory, "-lorchardpane_pairing"])
            ]
        ),
        .executableTarget(
            name: "PairingInterop",
            dependencies: ["OrchardStreamCore"],
            path: "Sources/PairingInterop"
        ),
        .testTarget(
            name: "OrchardStreamCoreTests",
            dependencies: ["OrchardStreamCore", "COrchardPairing"]
        )
    ],
    swiftLanguageModes: [.v6]
)
