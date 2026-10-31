// swift-tools-version: 5.9
import Foundation
import PackageDescription

let packageDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repositoryRoot = packageDirectory.deletingLastPathComponent()
let rustLibraryDirectory = repositoryRoot.appendingPathComponent("target/release").path

let package = Package(
    name: "OynaNativeClient",
    platforms: [.macOS(.v13)],
    dependencies: [.package(path: "../apple-client-core")],
    targets: [
        .executableTarget(
            name: "OynaNativeClient",
            dependencies: [.product(name: "OynaStreamCore", package: "apple-client-core")],
            path: "Sources/OynaNativeClient",
            linkerSettings: [
                .unsafeFlags([rustLibraryDirectory + "/liboyna_core_ffi.a"]),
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
