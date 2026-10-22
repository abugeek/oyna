// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "OrchardNativeClient",
    platforms: [.macOS(.v13)],
    targets: [
        .executableTarget(
            name: "OrchardNativeClient",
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
