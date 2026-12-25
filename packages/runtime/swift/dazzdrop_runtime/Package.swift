// swift-tools-version: 5.9
import PackageDescription

let package = Package(
  name: "DazzDropRuntime",
  platforms: [.macOS(.v13), .iOS(.v17)],
  products: [
    .library(name: "dazzdrop-runtime", targets: ["dazzdrop_runtime"])
  ],
  targets: [
    .target(name: "dazzdrop_runtime", dependencies: ["dazzdrop_runtimeFFI"]),
    .target(name: "dazzdrop_runtimeFFI", publicHeadersPath: "include"),
  ]
)
