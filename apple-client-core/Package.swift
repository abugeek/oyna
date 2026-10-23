// swift-tools-version: 6.4
import PackageDescription

let package = Package(
    name: "OrchardStreamCore",
    platforms: [.macOS(.v13), .iOS(.v27)],
    products: [.library(name: "OrchardStreamCore", targets: ["OrchardStreamCore"])],
    targets: [
        .target(name: "OrchardStreamCore"),
        .testTarget(name: "OrchardStreamCoreTests", dependencies: ["OrchardStreamCore"])
    ],
    swiftLanguageModes: [.v6]
)
