# AGENTS.md — OmniDrop

OmniDrop (`omnidrop.dazzlabs.io`) is powered by a shared Rust core (`crates/core`) and UniFFI runtime (`packages/runtime/rust`, `uniffi = "=0.31.2"`). Native desktop (`apps/desktop`) and mobile (`apps/mobile`) clients are SwiftUI Xcode projects designed to cross-compile to Windows, Linux, Android, and HarmonyOS via `libnativeapi/crossswift` (`CrossXcodeBuild`).

## Repository Layout

```text
omnidrop/
├── Cargo.toml                 # Rust workspace root (pinned uniffi + macos-size profile)
├── docs/
│   └── architecture.md        # Tech stack, dependency DAG, FFI codegen & build pipelines
├── crates/
│   └── core/                  # Pure platform-agnostic Rust core (omnidrop-core)
├── packages/
│   └── runtime/
│       ├── rust/              # Shared Rust UniFFI runtime (omnidrop_runtime) + uniffi-bindgen
│       └── swift/             # Shared SwiftPM bindings (omnidrop-runtime) for desktop & mobile
├── apps/
│   ├── desktop/               # Native macOS Xcode project (+ CrossSwift Win/Linux)
│   └── mobile/                # Native iOS Xcode project (+ CrossSwift Android/HarmonyOS)
└── scripts/                   # Codegen (codegen.py) and formatting (format.py)
```

## Core Conventions & Invariants

- **Canonical Identifiers**:
  - Domain: `omnidrop.dazzlabs.io`
  - macOS & iOS Bundle ID: `io.dazzlabs.omnidrop`
  - iOS Unit Tests Target ID: `io.dazzlabs.omnidrop.tests`
  - App Group: `group.io.dazzlabs.omnidrop`
  - Custom URL Scheme: `omnidrop://`
  - Rust crates: `omnidrop-core` (`crates/core`), `omnidrop_runtime` (`packages/runtime/rust`)
  - SwiftPM product & modules: product `omnidrop-runtime`, Swift module `omnidrop_runtime`, C FFI module `omnidrop_runtimeFFI`
- **Rust Dependency Hygiene**: Keep `crates/core` completely free of UI and platform-specific dependencies. Expose FFI boundaries strictly through `packages/runtime/rust`.
- **Decoupled Shared SwiftPM Runtime Package**: Never hardcode binary library paths inside `packages/runtime/swift/omnidrop_runtime/Package.swift`. Both `apps/desktop` and `apps/mobile` share this single SwiftPM package across macOS, iOS, Windows, Linux, Android, and HarmonyOS, while each client's build phase compiles and links the active target's native binary (`libomnidrop_desktop_runtime.dylib` on macOS, `libomnidrop_runtime.a` on iOS, `libomnidrop_runtime.so` on Android/Linux, `omnidrop_runtime.dll` on Windows).
- **Codegen & Portability**:
  - Never hand-edit generated bindings under `packages/runtime/swift/omnidrop_runtime/Sources/`.
  - After changing any `#[uniffi::export]` item in `packages/runtime/rust/`, run `python3 scripts/codegen.py`.
  - `scripts/generate/runtime_bindings.py` strips Apple-only `use ...` directives from `module.modulemap` so non-Apple Swift toolchains can compile `omnidrop_runtimeFFI`.
  - Guard Apple-only Swift APIs (`AppKit`, `UIKit`, `os`) with `#if os(...)` / `#if canImport(...)`.
- **Native Client Layering**: Organize `apps/desktop/OmniDrop/` and `apps/mobile/OmniDrop/` into `App/`, `Scenes/`, `Features/`, and `Shared/`. Do not create generic `Components/` directories, and never place `.gitkeep` files inside Xcode `PBXFileSystemSynchronizedRootGroup` folders.

## Common Commands

```bash
# Rust tests
cargo test --workspace

# Regenerate UniFFI bindings and format Rust + Swift
python3 scripts/codegen.py
python3 scripts/format.py --check

# Desktop (macOS) build
xcodebuild -project apps/desktop/OmniDrop.xcodeproj -scheme OmniDrop -configuration Debug CODE_SIGNING_ALLOWED=NO build

# Mobile (iOS Simulator) build & unit tests
xcodebuild -project apps/mobile/OmniDrop.xcodeproj -scheme OmniDrop -configuration Debug -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build

# Standalone mobile iOS runtime staticlib build (normally invoked by Xcode)
python3 apps/mobile/scripts/build_runtime.py --platform iphonesimulator --configuration Debug

# Optional CrossSwift checkout for non-Apple builds
python3 apps/desktop/scripts/bootstrap.py --crossswift-only
```

## Commits & PRs

- Write concise, clear imperative English commit messages focused on a single concern.
- Do not append attribution trailers to commits or pull request descriptions.
