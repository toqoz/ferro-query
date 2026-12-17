// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "WhitQuery",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [
        .library(name: "WhitQuery", targets: ["WhitQuery"]),
        .library(name: "WhitRestore", targets: ["WhitRestore"]),
    ],
    targets: [
        .target(name: "WhitQuery", path: "adapters/swift"),
        .target(name: "WhitRestore", path: "restore/swift", exclude: ["README.md"]),
        .testTarget(name: "WhitRestoreTests", dependencies: ["WhitRestore"], path: "restore/tests"),
    ]
)
