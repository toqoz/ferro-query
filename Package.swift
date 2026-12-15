// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "FerroQuery",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "FerroQuery", targets: ["FerroQuery"])],
    targets: [.target(name: "FerroQuery", path: "adapters/swift")]
)
