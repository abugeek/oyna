// swift-tools-version:5.7
import PackageDescription

let package = Package(
    name: "OrchardPaneHost",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(name: "orchardpane-host", targets: ["OrchardPaneHost"])
    ],
    targets: [
        .executableTarget(
            name: "OrchardPaneHost",
            path: "Sources/OrchardPaneHost",
            linkerSettings: [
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
