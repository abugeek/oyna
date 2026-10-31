// swift-tools-version: 6.3
import Foundation
import PackageDescription

// The core is linked as a static Rust library. `macos-host/build.sh` and
// `macos-client/build.sh` build it and generate the UniFFI Swift bindings
// before SwiftPM runs; generated sources are not committed.
let repositoryRoot = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
let rustRelease = repositoryRoot.appendingPathComponent("target/release").path

let package = Package(
    name: "OynaStreamCore",
    platforms: [.macOS(.v13), .iOS("27.0")],
    products: [.library(name: "OynaStreamCore", targets: ["OynaStreamCore"])],
    targets: [
        .target(
            name: "CCoreFfi",
            path: "Sources/CCoreFfi",
            publicHeadersPath: "include"
        ),
        .target(
            name: "OynaStreamCore",
            dependencies: ["CCoreFfi"],
            path: "Sources/OynaStreamCore",
            linkerSettings: [
                .unsafeFlags([rustRelease + "/liboyna_core_ffi.a"], .when(platforms: [.macOS])),
                .unsafeFlags(["-loyna_core_ffi"], .when(platforms: [.iOS])),
                .linkedFramework("LocalAuthentication"),
                .linkedFramework("Security")
            ]
        ),
        .testTarget(name: "OynaStreamCoreTests", dependencies: ["OynaStreamCore"])
    ],
    swiftLanguageModes: [.v6]
)
