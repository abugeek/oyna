// swift-tools-version:5.7
import Foundation
import PackageDescription

// The Swift host links the OYN2 transport core as a static library. `build.sh`
// builds it with Cargo before invoking SwiftPM; using an absolute -L path keeps
// `swift build` working from any current directory.
let packageDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repositoryRoot = packageDirectory.deletingLastPathComponent()
let rustLibraryDirectory = repositoryRoot.appendingPathComponent("target/release").path

let package = Package(
    name: "OynaHost",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(name: "oyna-host", targets: ["OynaHost"])
    ],
    dependencies: [.package(path: "../apple-client-core")],
    targets: [
        .target(
            name: "COYN2",
            path: "Sources/COYN2",
            publicHeadersPath: "include"
        ),
        .executableTarget(
            name: "OynaHost",
            dependencies: ["COYN2", .product(name: "OynaStreamCore", package: "apple-client-core")],
            path: "Sources/OynaHost",
            linkerSettings: [
                .unsafeFlags([rustLibraryDirectory + "/liboyna_core_ffi.a"]),
                .unsafeFlags(["-L", rustLibraryDirectory, "-loyna_transport"]),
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
