// swift-tools-version: 5.9
import Foundation
import PackageDescription

let packageDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repositoryRoot = packageDirectory.deletingLastPathComponent()
let rustLibraryDirectory = repositoryRoot.appendingPathComponent("target/release").path

let package = Package(
    name: "OrchardNativeClient",
    platforms: [.macOS(.v13)],
    dependencies: [.package(path: "../apple-client-core")],
    targets: [
        .executableTarget(
            name: "OrchardNativeClient",
            dependencies: [.product(name: "OrchardStreamCore", package: "apple-client-core")],
            path: "Sources/OrchardNativeClient",
            linkerSettings: [
                .unsafeFlags([rustLibraryDirectory + "/liborchardpane_core_ffi.a"]),
                .linkedFramework("AppKit"),
                .linkedFramework("AVFoundation"),
                .linkedFramework("CoreMedia"),
                .linkedFramework("CoreVideo"),
                .linkedFramework("Network"),
                .linkedFramework("VideoToolbox"),
            ]
        )
    ]
)
