// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "TicorawKit",
    platforms: [
        .macOS(.v13),
        .iOS(.v16),
    ],
    products: [
        .library(
            name: "TicorawKit",
            targets: ["TicorawKit"]
        ),
    ],
    targets: [
        .binaryTarget(
            name: "TicorawFFI",
            path: "Ticoraw.xcframework"
        ),
        .target(
            name: "TicorawKit",
            dependencies: ["TicorawFFI"],
            path: "Sources/TicorawKit"
        ),
    ]
)
