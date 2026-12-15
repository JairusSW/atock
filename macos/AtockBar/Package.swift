// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "AtockBar",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .executable(name: "AtockBar", targets: ["AtockBar"])
    ],
    targets: [
        .executableTarget(
            name: "AtockBar",
            path: "Sources/AtockBar"
        )
    ]
)
