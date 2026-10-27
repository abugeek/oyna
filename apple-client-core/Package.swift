// swift-tools-version: 6.3
import Foundation
import PackageDescription

// The pairing v2 PAKE and key schedule live in the Rust core so Swift, Kotlin and
// Rust cannot drift. `Package.swift` links its static library exactly as
// `macos-host/Package.swift` links liborchardpane_transport: an absolute -L path,
// because SwiftPM has no notion of a Cargo build directory.
let packageDirectory = URL(fileURLWithPath: #file).deletingLastPathComponent()
let repositoryRoot = packageDirectory.deletingLastPathComponent()

/// Where `liborchardpane_pairing.a` was built.
///
/// Defaults to the macOS release output. Cross builds (the iOS app) point this
/// at the device or simulator archive, e.g.
/// `docs/ios-client/.build/transport/iphoneos`.
let pairingLibraryDirectory = ProcessInfo.processInfo.environment["ORCHARDPANE_PAIRING_LIB"]
    ?? repositoryRoot.appendingPathComponent("target/release").path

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
