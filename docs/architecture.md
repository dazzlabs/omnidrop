# OmniDrop Engineering Architecture

This document records the OmniDrop tech stack, repository layout, module dependency DAG, canonical identifiers, Rust-to-client FFI codegen pipeline, and multi-platform build workflows.

---

## 1. Tech Stack Overview

| Layer | Technology | Responsibility |
| --- | --- | --- |
| **Shared Core** | Rust (`crates/core`, crate `omnidrop-core`) | Platform-agnostic domain logic with zero UI dependencies. |
| **Runtime FFI Bridge** | Rust (`packages/runtime/rust`, crate `omnidrop_runtime`) + `uniffi = "=0.31.2"` + Tokio | Exports a typed, async-capable FFI surface to Swift from one Rust runtime. |
| **Shared Swift Bindings** | SwiftPM (`packages/runtime/swift/omnidrop_runtime`) | Generated Swift bindings + portable C ABI module consumed by both desktop and mobile clients across all targets. |
| **Desktop Client** | Swift (`SwiftUI`) + Xcode 16 project (`apps/desktop/OmniDrop.xcodeproj`) + `CrossXcodeBuild` | Native macOS client cross-compilable to Windows and Linux via `libnativeapi/crossswift`. |
| **Mobile Client** | Swift (`SwiftUI`) + Xcode 16 project (`apps/mobile/OmniDrop.xcodeproj`) + `CrossXcodeBuild` | Native iOS client cross-compilable to Android and HarmonyOS via `libnativeapi/crossswift`. |

```mermaid
flowchart TB
    subgraph Clients["Native Clients"]
        Desktop["apps/desktop<br/>SwiftUI / CrossSwift<br/>(macOS / Windows / Linux)"]
        Mobile["apps/mobile<br/>SwiftUI / CrossSwift<br/>(iOS / Android / HarmonyOS)"]
    end

    subgraph Bindings["Generated Language Bindings (packages/runtime)"]
        SwiftRuntime["packages/runtime/swift/omnidrop_runtime<br/>(Shared SwiftPM + C ABI)"]
    end

    subgraph Rust["Shared Rust Workspace"]
        Runtime["packages/runtime/rust<br/>omnidrop_runtime<br/>(lib / cdylib / staticlib)"]
        Core["crates/core<br/>omnidrop-core"]
    end

    Desktop --> SwiftRuntime
    Mobile --> SwiftRuntime
    SwiftRuntime --> Runtime
    Runtime --> Core
```

---

## 2. Canonical Identifiers & Deployment Targets

| Category | Value | Notes |
| --- | --- | --- |
| **Domain** | `omnidrop.dazzlabs.io` | Canonical product domain |
| **macOS & iOS Bundle ID** | `io.dazzlabs.omnidrop` | Primary desktop and mobile application bundle identifier |
| **iOS Unit Tests Bundle ID** | `io.dazzlabs.omnidrop.tests` | `apps/mobile/OmniDrop.xcodeproj` test target |
| **App Group** | `group.io.dazzlabs.omnidrop` | Shared Apple app group container |
| **Custom URL Scheme** | `omnidrop://` | Application deep link scheme |
| **Rust Core Crate** | `omnidrop-core` | Path: `crates/core` |
| **Rust Runtime Crate** | `omnidrop_runtime` | Path: `packages/runtime/rust` (`cdylib`, `staticlib`, `lib`) |
| **SwiftPM Product / Modules** | Product `omnidrop-runtime`, Swift `omnidrop_runtime`, C FFI `omnidrop_runtimeFFI` | Single shared package at `packages/runtime/swift/omnidrop_runtime` |
| **Deployment Targets** | macOS `13.0`, iOS `17.0` | Defined in Xcode projects and `Package.swift` |

---

## 3. Repository Layout & Dependency DAG

```text
omnidrop/
├── Cargo.toml
├── AGENTS.md
├── docs/
│   └── architecture.md
├── crates/
│   └── core/
├── packages/
│   └── runtime/
│       ├── rust/
│       └── swift/omnidrop_runtime/
├── apps/
│   ├── desktop/
│   │   ├── OmniDrop.xcodeproj/
│   │   ├── OmniDrop/{App,Scenes,Features,Shared}/
│   │   └── scripts/{bootstrap.py,build_runtime.py,embed_libraries.py}
│   └── mobile/
│       ├── OmniDrop.xcodeproj/
│       ├── OmniDrop/{App,Scenes,Features,Shared}/
│       ├── OmniDropTests/
│       └── scripts/build_runtime.py
└── scripts/
    ├── codegen.py
    ├── format.py
    └── generate/
        ├── _common.py
        └── runtime_bindings.py
```

```mermaid
graph BT
    Core["crates/core (omnidrop-core)"]
    Runtime["packages/runtime/rust (omnidrop_runtime)"]
    Runtime --> Core
```

---

## 4. Rust -> UniFFI -> Swift Codegen Pipeline

Running `python3 scripts/codegen.py` executes:

1. `scripts/generate/runtime_bindings.py`:
   - Compiles the host Release `cdylib` for `packages/runtime/rust` and resolves its path via `cargo metadata`.
   - Runs the workspace-embedded `cargo run --quiet --release --bin uniffi-bindgen` (requiring no globally installed `uniffi-bindgen` CLI).
   - Emits Swift bindings to `packages/runtime/swift/omnidrop_runtime/Sources/omnidrop_runtime/Generated/` and deploys `omnidrop_runtimeFFI.h` + `module.modulemap` to `packages/runtime/swift/omnidrop_runtime/Sources/omnidrop_runtimeFFI/include/`.
   - Strips Apple Clang-specific `use ...` directives from `module.modulemap` so non-Apple Swift toolchains (Windows, Linux, Android, HarmonyOS) can compile `omnidrop_runtimeFFI` cleanly.
2. `scripts/format.py`:
   - Runs `cargo fmt --all` and `swift-format` (or `swift format`) across repository sources.

---

## 5. Multi-Platform Native Runtime Builds

The shared SwiftPM package at `packages/runtime/swift/omnidrop_runtime` exposes only Swift source and C headers—no prebuilt binary paths are hardcoded. Each client stages and links the Rust artifact produced for its active target:

| Client | Platform | Build Tool | Native Artifact | Notes |
| --- | --- | --- | --- | --- |
| `apps/desktop` | **macOS** | Apple `xcodebuild` | `apps/desktop/.build/runtime/libomnidrop_desktop_runtime.dylib` | `apps/desktop/scripts/build_runtime.py` builds active archs (`dev` for Debug, `macos-size` + `strip -x` for Release), `lipo`s, and sets `@executable_path/../Frameworks/libomnidrop_desktop_runtime.dylib`; `embed_libraries.py` copies into `Contents/Frameworks/`. |
| `apps/desktop` | **Windows / Linux** | `CrossXcodeBuild` (`apps/desktop/.deps/crossswift`) | `omnidrop_runtime.dll` / `libomnidrop_runtime.so` | Uses the same `apps/desktop/OmniDrop.xcodeproj`; bootstrap `crossswift` via `python3 apps/desktop/scripts/bootstrap.py --crossswift-only`. |
| `apps/mobile` | **iOS** | Apple `xcodebuild` | `apps/mobile/.build/runtime/{device,simulator}/libomnidrop_runtime.a` | `apps/mobile/scripts/build_runtime.py` builds slices matching `PLATFORM_NAME`/`ARCHS`/`CONFIGURATION` (`dev` for Debug, `release` for Release), `lipo`s multi-arch simulator slices, and writes `apps/mobile/.build/runtime/<PLATFORM_NAME>/libomnidrop_runtime.stamp`. |
| `apps/mobile` | **Android / HarmonyOS** | `CrossXcodeBuild` | `libomnidrop_runtime.so` | Uses the same `apps/mobile/OmniDrop.xcodeproj` and shared `packages/runtime/swift/omnidrop_runtime` package via CrossSwift. |

---

## 6. Verification Commands

```bash
cargo test --workspace
python3 scripts/codegen.py
python3 scripts/format.py --check
xcodebuild -project apps/desktop/OmniDrop.xcodeproj -scheme OmniDrop -configuration Debug CODE_SIGNING_ALLOWED=NO build
xcodebuild -project apps/mobile/OmniDrop.xcodeproj -scheme OmniDrop -configuration Debug -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build
```
