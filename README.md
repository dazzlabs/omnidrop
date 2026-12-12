# OmniDrop

OmniDrop (`omnidrop.dazzlabs.io`) is a cross-platform application powered by a shared Rust core (`omnidrop-core`) and UniFFI runtime (`omnidrop_runtime`), with native SwiftUI desktop (`apps/desktop`) and mobile (`apps/mobile`) clients cross-compiled to non-Apple platforms via CrossSwift (`CrossXcodeBuild`).

## Repository Layout

```text
omnidrop/
├── Cargo.toml                 # Rust workspace manifest
├── AGENTS.md                  # Repository conventions for coding agents
├── docs/
│   └── architecture.md        # Engineering architecture and build pipelines
├── crates/
│   └── core/                  # Pure platform-agnostic Rust domain core (omnidrop-core)
├── packages/
│   └── runtime/
│       ├── rust/              # UniFFI runtime bridge + embedded uniffi-bindgen
│       └── swift/             # Shared local SwiftPM package (generated Swift + C ABI)
├── apps/
│   ├── desktop/               # Native macOS SwiftUI Xcode project (+ Win/Linux CrossSwift)
│   └── mobile/                # Native iOS SwiftUI Xcode project (+ Android/HarmonyOS CrossSwift)
└── scripts/                   # Codegen and formatting scripts
```

## Quick Start

```bash
# Run Rust workspace tests
cargo test --workspace

# Regenerate UniFFI Swift bindings and format sources
python3 scripts/codegen.py
python3 scripts/format.py --check

# Build desktop app (macOS)
xcodebuild \
  -project apps/desktop/OmniDrop.xcodeproj \
  -scheme OmniDrop \
  -configuration Debug \
  CODE_SIGNING_ALLOWED=NO \
  build

# Build mobile app (iOS Simulator)
xcodebuild \
  -project apps/mobile/OmniDrop.xcodeproj \
  -scheme OmniDrop \
  -configuration Debug \
  -destination 'generic/platform=iOS Simulator' \
  CODE_SIGNING_ALLOWED=NO \
  build

# Bootstrap CrossSwift for non-Apple cross-compilation (optional)
python3 apps/desktop/scripts/bootstrap.py --crossswift-only
```
