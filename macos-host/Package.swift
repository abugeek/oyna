// swift-tools-version:5.7
import Foundation
import PackageDescription

// The Swift host links the OPV2 transport core as a static library. `build.sh`
// builds it with Cargo before invoking SwiftPM; using an absolute -L path keeps
// `swift build` working from any current directory.
let packageDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repositoryRoot = packageDirectory.deletingLastPathComponent()
let rustLibraryDirectory = repositoryRoot.appendingPathComponent("target/release").path

let package = Package(
    name: "OrchardPaneHost",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(name: "orchardpane-host", targets: ["OrchardPaneHost"])
    ],
    dependencies: [.package(path: "../apple-client-core")],
    targets: [
        .target(
            name: "COPV2",
            path: "Sources/COPV2",
            publicHeadersPath: "include"
        ),
        .executableTarget(
            name: "OrchardPaneHost",
            dependencies: ["COPV2", .product(name: "OrchardStreamCore", package: "apple-client-core")],
            path: "Sources/OrchardPaneHost",
            linkerSettings: [
                .unsafeFlags([rustLibraryDirectory + "/liborchardpane_core_ffi.a"]),
                .unsafeFlags(["-L", rustLibraryDirectory, "-lorchardpane_transport"]),
                .linkedFramework("ScreenCaptureKit"),
                .linkedFramework("VideoToolbox"),
                .linkedFramework("CoreMedia"),
                .linkedFramework("CoreVideo"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("ApplicationServices"),
                .linkedFramework("AppKit")
            ]
        )
    ]
)
