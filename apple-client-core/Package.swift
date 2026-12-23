// swift-tools-version: 6.3
import Foundation
import PackageDescription

// The core and the shared viewer logic are linked as static Rust libraries.
// `macos-host/build.sh` builds them and generates the UniFFI Swift bindings
// before SwiftPM runs; generated sources are not committed.
//
// On macOS the link is one merged archive, `liboyna_apple.a`. Each FFI
// staticlib embeds its own copy of `oyna-transport`, so linking two of them is
// a duplicate-symbol error as soon as a third joins — which is what the
// menu-bar app does. `macos-host/build.sh` merges them with `libtool`.
//
// iOS links the per-crate archives by name because the app is built from a
// framework that carries them; it never links the host FFI, so it has no third
// copy to collide with.
let repositoryRoot = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
let rustRelease = repositoryRoot.appendingPathComponent("target/release").path

let package = Package(
    name: "OynaStreamCore",
    platforms: [.macOS(.v13), .iOS("27.0")],
    products: [
        .library(name: "OynaStreamCore", targets: ["OynaStreamCore"]),
        // Decode and present. A separate product so a consumer that only pairs
        // devices does not link Metal and VideoToolbox.
        .library(name: "OynaRender", targets: ["OynaRender"]),
        // Drop: sending a photo to a device next to this one.
        .library(name: "OynaDrop", targets: ["OynaDrop"]),
    ],
    targets: [
        .target(
            name: "CCoreFfi",
            path: "Sources/CCoreFfi",
            publicHeadersPath: "include"
        ),
        .target(
            name: "CViewerFfi",
            path: "Sources/CViewerFfi",
            publicHeadersPath: "include"
        ),
        .target(
            name: "OynaStreamCore",
            dependencies: ["CCoreFfi", "CViewerFfi"],
            path: "Sources/OynaStreamCore",
            linkerSettings: [
                .unsafeFlags([rustRelease + "/liboyna_apple.a"], .when(platforms: [.macOS])),
                .unsafeFlags(["-loyna_core_ffi"], .when(platforms: [.iOS])),
                .unsafeFlags(["-loyna_viewer_ffi"], .when(platforms: [.iOS])),
                .linkedFramework("LocalAuthentication"),
                .linkedFramework("Security")
            ]
        ),
        .testTarget(name: "OynaStreamCoreTests", dependencies: ["OynaStreamCore"]),
        // Decode and present for every Apple viewer. Separate from
        // `OynaStreamCore` so the identity/pairing code does not drag Metal and
        // VideoToolbox into a process that never draws a frame.
        .target(
            name: "OynaRender",
            dependencies: ["OynaStreamCore"],
            path: "Sources/OynaRender",
            linkerSettings: [
                .linkedFramework("CoreVideo"),
                .linkedFramework("Metal"),
                .linkedFramework("QuartzCore"),
                .linkedFramework("VideoToolbox")
            ]
        ),
        .target(
            name: "OynaDrop",
            dependencies: ["OynaStreamCore"],
            path: "Sources/OynaDrop",
            linkerSettings: [
                .linkedFramework("AVFoundation"),
                .linkedFramework("ImageIO"),
                .linkedFramework("MetalKit")
            ]
        ),
        .testTarget(name: "OynaDropTests", dependencies: ["OynaDrop"]),
        .testTarget(
            name: "OynaRenderTests",
            dependencies: ["OynaRender"],
            path: "Tests/OynaRenderTests",
            resources: [.copy("Fixtures")]
        )
    ],
    swiftLanguageModes: [.v6]
)
