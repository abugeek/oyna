// swift-tools-version: 6.3
import Foundation
import PackageDescription

// The core and the shared viewer logic are linked as static Rust libraries.
// `macos-host/build.sh` builds them and generates the UniFFI Swift bindings
// before SwiftPM runs; generated sources are not committed.
//
// Two static libraries, not one: `oyna-viewer-ffi` carries the controller
// mapping, the on-screen gamepad layout and the Desk/Game rule table, which the
// viewer needs and the identity/pairing core does not. Both contain
// `oyna-protocol`, and the linker takes the first definition it finds, so the
// duplication costs archive size and nothing else.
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
                .unsafeFlags([rustRelease + "/liboyna_core_ffi.a"], .when(platforms: [.macOS])),
                .unsafeFlags(["-loyna_core_ffi"], .when(platforms: [.iOS])),
                .unsafeFlags([rustRelease + "/liboyna_viewer_ffi.a"], .when(platforms: [.macOS])),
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
        .testTarget(
            name: "OynaRenderTests",
            dependencies: ["OynaRender"],
            path: "Tests/OynaRenderTests",
            resources: [.copy("Fixtures")]
        )
    ],
    swiftLanguageModes: [.v6]
)
