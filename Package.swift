// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "WhitQuery",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "WhitQuery", targets: ["WhitQuery"])],
    targets: [.target(name: "WhitQuery", path: "adapters/swift")]
)
