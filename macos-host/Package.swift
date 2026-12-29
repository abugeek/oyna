// swift-tools-version:5.7
import Foundation
import PackageDescription

// The Swift host links the OYN2 transport core as a static library. `build.sh`
// builds it with Cargo before invoking SwiftPM; using an absolute -L path keeps
// `swift build` working from any current directory.
let packageDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repositoryRoot = packageDirectory.deletingLastPathComponent()
let rustLibraryDirectory = repositoryRoot.appendingPathComponent("target/release").path

// The host lives in a library so the menu-bar app (01-A3) and the CLI drive
// the same code, and so 09-M7 can swap the engine behind one protocol.
// The Rust archive itself comes from `OynaStreamCore` (the merged
// `liboyna_apple.a`); these are only the frameworks the host code calls into.
let hostLinkerSettings: [LinkerSetting] = [
    .linkedFramework("ScreenCaptureKit"),
    .linkedFramework("VideoToolbox"),
    .linkedFramework("CoreMedia"),
    .linkedFramework("CoreVideo"),
    .linkedFramework("CoreGraphics"),
    .linkedFramework("ApplicationServices"),
    .linkedFramework("AppKit")
]

// The login-window helper (`oyna-host --login-window`) posts input while
// `loginwindow` owns the session. CoreGraphics will not deliver synthetic
// events from a process that has not declared itself a pre-login app, and the
// call can hang instead of failing. The marker is a Mach-O section, the same
// one Apple's IOHIDFamily sample and OSXvnc use. It is inert in a user session.
let loginWindowLinkerSettings: [LinkerSetting] = [
    .unsafeFlags([
        "-Xlinker", "-sectcreate",
        "-Xlinker", "__CGPreLoginApp",
        "-Xlinker", "__cgpreloginapp",
        "-Xlinker", "/dev/null"
    ])
]

/// The Rust engine's control surface (plan 09-M6). `build.sh` generates the
/// UniFFI sources into `Sources/OynaHostFfi` and `Sources/CHostFfi/include`
/// before SwiftPM loads the package.
///
/// No archive here: `OynaHostFfi` depends on `OynaStreamCore`, which already
/// links the merged `liboyna_apple.a`. Declaring it in both places puts the
/// same archive on the link line twice, and the linker then pulls every member
/// twice — which is a duplicate-symbol error, not a harmless repeat.
let hostFfiLinkerSettings: [LinkerSetting] = [
    .linkedFramework("ScreenCaptureKit"),
    .linkedFramework("VideoToolbox"),
    .linkedFramework("CoreMedia"),
    .linkedFramework("CoreVideo"),
    .linkedFramework("CoreGraphics"),
    .linkedFramework("ApplicationServices"),
    .linkedFramework("AppKit")
]

let package = Package(
    name: "OynaHost",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(name: "oyna-host", targets: ["OynaHost"]),
        .library(name: "OynaHostKit", targets: ["OynaHostKit"]),
        .library(name: "OynaHostFfi", targets: ["OynaHostFfi"])
    ],
    dependencies: [.package(path: "../apple-client-core")],
    targets: [
        .target(
            name: "COYN2",
            path: "Sources/COYN2",
            publicHeadersPath: "include"
        ),
        .target(
            name: "CHostFfi",
            path: "Sources/CHostFfi",
            publicHeadersPath: "include"
        ),
        .target(
            name: "OynaHostFfi",
            dependencies: [
                "CHostFfi",
                // For the merged Rust archive, not for the Swift API.
                .product(name: "OynaStreamCore", package: "apple-client-core"),
            ],
            path: "Sources/OynaHostFfi",
            linkerSettings: hostFfiLinkerSettings
        ),
        .target(
            name: "OynaHostKit",
            dependencies: ["COYN2", .product(name: "OynaStreamCore", package: "apple-client-core")],
            path: "Sources/OynaHostKit"
        ),
        .executableTarget(
            name: "OynaHost",
            dependencies: ["OynaHostKit"],
            path: "Sources/OynaHost",
            linkerSettings: hostLinkerSettings + loginWindowLinkerSettings
        ),
        .testTarget(
            name: "OynaHostKitTests",
            dependencies: [
                "OynaHostKit", "OynaHostFfi",
                .product(name: "OynaRender", package: "apple-client-core"),
                .product(name: "OynaStreamCore", package: "apple-client-core")
            ],
            path: "Tests/OynaHostKitTests",
            // The kit is a static library, so every product that links it has
            // to carry the Rust archives too; the tests exercise the kit's
            // real Rust-backed paths rather than a stub.
            linkerSettings: hostLinkerSettings
        )
    ]
)
