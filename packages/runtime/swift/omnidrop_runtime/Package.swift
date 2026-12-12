// swift-tools-version: 5.9
import PackageDescription

let package = Package(
  name: "OmniDropRuntime",
  platforms: [.macOS(.v13), .iOS(.v17)],
  products: [
    .library(name: "omnidrop-runtime", targets: ["omnidrop_runtime"])
  ],
  targets: [
    .target(name: "omnidrop_runtime", dependencies: ["omnidrop_runtimeFFI"]),
    .target(name: "omnidrop_runtimeFFI", publicHeadersPath: "include"),
  ]
)
