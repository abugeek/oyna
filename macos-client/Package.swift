// swift-tools-version: 5.9
import PackageDescription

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
