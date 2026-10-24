// swift-tools-version: 6.3
import PackageDescription

let package = Package(
    name: "OrchardStreamCore",
    platforms: [.macOS(.v13), .iOS("27.0")],
    products: [.library(name: "OrchardStreamCore", targets: ["OrchardStreamCore"])],
    targets: [
        .target(name: "OrchardStreamCore"),
        .testTarget(name: "OrchardStreamCoreTests", dependencies: ["OrchardStreamCore"])
    ],
    swiftLanguageModes: [.v6]
)
