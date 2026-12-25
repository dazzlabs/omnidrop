# OmniDrop Engineering Architecture

This document defines OmniDrop's concrete tech stack, canonical identifiers, repository layout, crate dependency DAG, Rust-to-Swift UniFFI codegen pipeline, multi-platform build workflows, runtime internals, and physical storage layout.

> **Spec Boundary**: Implementation-agnostic product semantics, domain entity field catalogs, state machines, wire contracts, and client UX specifications live in [`specs/README.md`](../specs/README.md) ([`core.md`](../specs/core.md), [`adapters.md`](../specs/adapters.md), [`transport.md`](../specs/transport.md), [`protocol.md`](../specs/protocol.md), [`clients/desktop.md`](../specs/clients/desktop.md), [`clients/cli.md`](../specs/clients/cli.md), [`clients/mobile.md`](../specs/clients/mobile.md), and [`clients/web.md`](../specs/clients/web.md)). This document covers engineering implementation choices only and never duplicates domain field tables from `specs/`. End-user installation guides and FAQs are kept separate from internal engineering docs (reserved for `docs/guides/` or `website/` `[planned]`).

---

## 1. Stack Overview & Layered Topology

| Layer | Module / Path | Technology | Responsibility |
| --- | --- | --- | --- |
| **Domain Core** | `crates/core` (`omnidrop-core`) | Pure Rust (zero UI/net/OS deps) | Domain entities, canonical enums, 65 `ErrorCode`s, `Transfer` & `WebSession` state machines, path confinement, and the `ProtocolAdapter` trait. |
| **Wire & Crypto** | `crates/protocol` (`omnidrop-protocol`) | Rust (Ed25519, X25519, HKDF, AEAD) | OmniDrop wire framing, E2E AEAD/pairing cryptography, and the 41 Control API + 16 structured event DTOs. |
| **Persistence & Staging** | `crates/storage` (`omnidrop-storage`) | Rust + SQLite (WAL) | `db.sqlite3` persistence, OS credential store trait, same-volume hidden atomic staging, and `runtime.lock` crash recovery. |
| **Network & Local IPC** | `crates/transport` (`omnidrop-transport`) | Rust + Tokio | LAN discovery (mDNS/DNS-SD) & direct streams, zero-knowledge relay client, `WebSession` local/relay endpoint, and local-only IPC server/client. |
| **Protocol Adapters** | `crates/adapters` (`omnidrop-adapters`) | Rust | Multi-protocol adapter registry, deterministic device deduplication & routing, and `omnidrop`, `localsend`, `quick_share`, and `airdrop` adapter modules. |
| **Runtime Engine** | `crates/engine` (`omnidrop-engine`) | Rust + Tokio | Single-instance local runtime orchestrating all 41 Control APIs, `(epoch, seq)` event bus, `claims_incoming_ui` arbitration, `detach_on_disconnect`, and shutdown drain. |
| **CLI & Headless Daemon** | `apps/cli` (`omnidrop-cli`, bin `omnidrop`) | Single Rust binary | `noun + verb` developer CLI (`Attach-First` with `cli_ephemeral` fallback) and embedded `omnidrop daemon` headless host (`owner_kind = daemon`), eliminating CLI/daemon version skew. |
| **UniFFI Bridge** | `packages/runtime/rust` (`omnidrop_runtime`) | Rust + `uniffi = "=0.31.2"` + Tokio | Exports a typed, async FFI boundary (`lib` / `cdylib` / `staticlib` + embedded `uniffi-bindgen`) wrapping `omnidrop-engine` for native clients. |
| **Shared Swift Bindings** | `packages/runtime/swift/omnidrop_runtime` | Local SwiftPM package | Generated Swift bindings (`omnidrop_runtime`) + portable C ABI (`omnidrop_runtimeFFI`) consumed by desktop and mobile across all targets. |
| **Desktop Client** | `apps/desktop` (`OmniDrop.xcodeproj`) | SwiftUI (Xcode 16) + `CrossXcodeBuild` | Native macOS client cross-compilable to Windows and Linux via `libnativeapi/crossswift`. |
| **Mobile Client** | `apps/mobile` (`OmniDrop.xcodeproj`) | SwiftUI (Xcode 16) + `CrossXcodeBuild` | Native iOS client cross-compilable to Android and HarmonyOS via `libnativeapi/crossswift`. |
| **Zero-Knowledge Relay** `[planned]` | `apps/relay` `[planned]` | Stateless in-memory server | Real-time ciphertext bridge hosted at `omnidrop.dazzlabs.io` (zero disk storage, zero plaintext access). |
| **Clientless Web Guest** `[planned]` | `apps/web` `[planned]` | Browser static web app | Zero-install guest transfer UI communicating over `web_local` / `web_relay` with keys isolated in URL fragments. |

```mermaid
flowchart TB
    subgraph Surfaces["Client Surfaces"]
        Desktop["apps/desktop<br/>SwiftUI / CrossSwift<br/>(macOS / Windows / Linux)"]
        Mobile["apps/mobile<br/>SwiftUI / CrossSwift<br/>(iOS / Android / HarmonyOS)"]
        CLI["apps/cli (omnidrop)<br/>CLI + embedded daemon"]
        Web["apps/web [planned]<br/>Clientless Browser Guest"]
    end

    subgraph Bridge["UniFFI / SwiftPM Boundary"]
        SwiftPkg["packages/runtime/swift/omnidrop_runtime<br/>(omnidrop_runtime + omnidrop_runtimeFFI)"]
        RustFFI["packages/runtime/rust (omnidrop_runtime)<br/>uniffi = '=0.31.2'"]
    end

    subgraph Engine["Single-Instance Local Runtime (crates/)"]
        RuntimeEngine["crates/engine (omnidrop-engine)<br/>41 Control APIs · (epoch, seq) Event Bus · Arbitration"]
        Adapters["crates/adapters (omnidrop-adapters)<br/>omnidrop · localsend · quick_share · airdrop"]
        Transport["crates/transport (omnidrop-transport)<br/>LAN · Relay Client · Web Endpoint · Local IPC"]
        Storage["crates/storage (omnidrop-storage)<br/>SQLite WAL · Credential Store · Atomic Staging · runtime.lock"]
        Protocol["crates/protocol (omnidrop-protocol)<br/>Wire Framing · E2E AEAD/Pairing · DTOs"]
        Core["crates/core (omnidrop-core)<br/>Entities · 65 ErrorCodes · State Machines · Path Confinement"]
    end

    subgraph External["Host Storage & Network"]
        LocalFS["SQLite db.sqlite3 · runtime.lock · Staging · OS Credential Store"]
        Peers["LAN / Proximity Peers<br/>(OmniDrop · LocalSend · Quick Share · AirDrop)"]
        Relay["apps/relay [planned]<br/>omnidrop.dazzlabs.io"]
    end

    Desktop --> SwiftPkg
    Mobile --> SwiftPkg
    SwiftPkg --> RustFFI
    RustFFI --> RuntimeEngine
    CLI <-->|"Local IPC (Attach) or Embedded (daemon / cli_ephemeral)"| RuntimeEngine

    RuntimeEngine --> Adapters
    RuntimeEngine --> Storage
    RuntimeEngine --> Transport
    Adapters --> Transport
    Transport --> Protocol
    Storage --> Core
    Protocol --> Core

    Storage <--> LocalFS
    Transport <--> Peers
    Transport <-->|"encrypted_relay / web_relay"| Relay
    Web <-->|"web_local / web_relay"| Transport
    Web <-->|"web_relay"| Relay
```

---

## 2. Canonical Identifiers & Deployment Targets

| Category | Value | Notes |
| --- | --- | --- |
| **Primary Domain** | `omnidrop.dazzlabs.io` | Canonical product domain and default zero-knowledge relay host (`https://omnidrop.dazzlabs.io`, overrideable via `ReceiveSettings.relay_endpoint`) |
| **macOS & iOS Bundle ID** | `io.dazzlabs.omnidrop` | Primary desktop and mobile application bundle identifier |
| **iOS Unit Tests Target ID** | `io.dazzlabs.omnidrop.tests` | `apps/mobile/OmniDrop.xcodeproj` unit test target |
| **iOS Share Extension ID** `[planned]` | `io.dazzlabs.omnidrop.share` | Future iOS Share Extension sharing `group.io.dazzlabs.omnidrop` |
| **App Group** | `group.io.dazzlabs.omnidrop` | Shared Apple app group container for iOS main app + Share Extension and sandboxed macOS builds |
| **OS Credential Namespace** | `io.dazzlabs.omnidrop` | Keychain / Credential Manager / Secret Service namespace for long-term identity keys and adapter PIN secrets |
| **Custom URL Scheme** | `omnidrop://` | Deep-link and QR pairing URI scheme (see [`specs/transport.md`](../specs/transport.md)) |
| **mDNS Service Type** | `_omnidrop._tcp.local.` | OmniDrop Protocol LAN DNS-SD presence advertisement |
| **Rust Library Crates** | `omnidrop-core`, `omnidrop-protocol`, `omnidrop-storage`, `omnidrop-transport`, `omnidrop-adapters`, `omnidrop-engine` | Workspace members under `crates/{core,protocol,storage,transport,adapters,engine}` |
| **Rust CLI Binary Crate** | `omnidrop-cli` (bin `omnidrop`) | Workspace member at `apps/cli` |
| **Rust UniFFI Crate** | `omnidrop_runtime` | Path `packages/runtime/rust` (`lib`, `cdylib`, `staticlib` + `uniffi-bindgen` bin) |
| **SwiftPM Product / Modules** | Product `omnidrop-runtime`, Swift `omnidrop_runtime`, C FFI `omnidrop_runtimeFFI` | Single shared package at `packages/runtime/swift/omnidrop_runtime` |
| **Apple Deployment Targets** | macOS `13.0`, iOS `17.0` | Declared in Xcode projects and `Package.swift` |

---

## 3. Repository Layout, Client Structure & Crate Dependency DAG

```text
omnidrop/
├── Cargo.toml                                # Rust workspace root (pinned uniffi + [profile.macos-size])
├── AGENTS.md                                 # Concise operational rules for coding agents
├── README.md                                 # Project overview and quick start
├── specs/                                    # Implementation-agnostic product & protocol specs
│   ├── README.md
│   ├── core.md                               # Topology, entities, state machines, recovery
│   ├── adapters.md                           # 4-protocol capabilities, deduplication, security
│   ├── transport.md                          # Channels, discovery, zero-knowledge relay, pairing
│   ├── protocol.md                           # 41 Control APIs, 16 events, wire frames, 65 ErrorCodes
│   └── clients/{desktop,cli,mobile,web}.md   # Surface interaction specifications
├── docs/
│   ├── architecture.md                       # This engineering architecture document
│   └── design/                               # Internal UI layout prototypes
├── crates/
│   ├── core/                                 # omnidrop-core: entities, enums, 65 ErrorCodes, state machines, path confinement, ProtocolAdapter trait
│   ├── protocol/                             # omnidrop-protocol: wire framing, E2E AEAD/pairing crypto, 41 Control API & 16 event DTOs
│   ├── storage/                              # omnidrop-storage: SQLite WAL, OS credential store trait, atomic staging, runtime.lock recovery
│   ├── transport/                            # omnidrop-transport: LAN discovery/direct, relay client, WebSession endpoint, local IPC
│   ├── adapters/                             # omnidrop-adapters: adapter registry, deterministic dedup, omnidrop/localsend/quick_share/airdrop
│   └── engine/                               # omnidrop-engine: local runtime engine, event bus, arbitration, detach & shutdown drain
├── packages/
│   └── runtime/
│       ├── rust/                             # omnidrop_runtime: UniFFI bridge + embedded uniffi-bindgen
│       └── swift/omnidrop_runtime/           # Shared decoupled SwiftPM package (Generated Swift + portable C ABI)
├── apps/
│   ├── cli/                                  # omnidrop-cli (bin: omnidrop): noun+verb CLI + embedded daemon
│   ├── desktop/                              # macOS SwiftUI Xcode 16 project (+ CrossSwift Win/Linux)
│   │   ├── OmniDrop.xcodeproj/
│   │   ├── OmniDrop/{App,Scenes,Features,Shared}/
│   │   └── scripts/{bootstrap.py,build_runtime.py,embed_libraries.py}
│   ├── mobile/                               # iOS SwiftUI Xcode 16 project (+ CrossSwift Android/HarmonyOS)
│   │   ├── OmniDrop.xcodeproj/
│   │   ├── OmniDrop/{App,Scenes,Features,Shared}/
│   │   ├── OmniDropTests/
│   │   └── scripts/build_runtime.py
│   ├── relay/                                # [planned] Stateless zero-knowledge relay service (omnidrop.dazzlabs.io)
│   └── web/                                  # [planned] Clientless browser guest web client
└── scripts/
    ├── check_architecture.py                 # Verifies Rust DAG, Swift layering/portability & repo hygiene
    ├── codegen.py                            # Regenerates UniFFI Swift bindings + formats Rust & Swift
    ├── format.py                             # Workspace rustfmt + swift-format driver
    ├── generate_phosphor_icons.py            # Generates pure-SwiftUI Phosphor vector MobileIcon.swift
    └── generate/
        ├── _common.py
        └── runtime_bindings.py               # Builds host cdylib -> uniffi-bindgen -> portable SwiftPM layout
```

### Native Client UI Layering (`apps/desktop` & `apps/mobile`)

Both SwiftUI Xcode projects follow the `App/` · `Scenes/` · `Features/` · `Shared/` structure:

- `App/` — App entry point, scene wiring, menu bar/tray integration, and platform adapters (`App/Platform/`).
- `Scenes/` — Top-level window and screen shells organized by concrete UI role (`Views/` + `Dialogs/` for main shells, `Views/` + `Tabs/` + `Dialogs/` for settings) — never flat catch-all `Scenes/Sheets/` or `Components/` folders.
- `Features/` — Composable domain modules (`<Feature>/{Models,Store,Services?,Views,Dialogs?}`), never generic `Components/` folders.
- `Shared/` — Cross-scene/cross-feature product views (`Shared/Views/`, including pure-SwiftUI Phosphor vector `MobileIcon.swift`), `Runtime/` FFI bridges, `Appearance/`, `Models/`, and localization catalogs (`Shared/Localization/` `[planned]`).
- Never place `.gitkeep` files inside Xcode `PBXFileSystemSynchronizedRootGroup` folders.

### Workspace Crate Dependency DAG

Dependencies flow strictly downward with zero cycles; `crates/core` remains completely free of UI, networking, async runtime, and OS-specific dependencies:

```mermaid
graph BT
    Core["crates/core<br/>(omnidrop-core)"]
    Protocol["crates/protocol<br/>(omnidrop-protocol)"]
    Storage["crates/storage<br/>(omnidrop-storage)"]
    Transport["crates/transport<br/>(omnidrop-transport)"]
    Adapters["crates/adapters<br/>(omnidrop-adapters)"]
    Engine["crates/engine<br/>(omnidrop-engine)"]
    CLI["apps/cli<br/>(omnidrop-cli)"]
    FFI["packages/runtime/rust<br/>(omnidrop_runtime)"]

    Protocol --> Core
    Storage --> Core
    Transport --> Protocol
    Transport --> Core
    Adapters --> Transport
    Adapters --> Protocol
    Adapters --> Core
    Engine --> Adapters
    Engine --> Storage
    Engine --> Transport
    Engine --> Protocol
    Engine --> Core
    CLI --> Engine
    CLI --> Transport
    CLI --> Protocol
    CLI --> Core
    FFI --> Engine
    FFI --> Protocol
    FFI --> Core
```

---

## 4. Rust -> UniFFI -> Swift Codegen & FFI Discipline

### FFI Crate & Regeneration Pipeline

- `packages/runtime/rust` pins `uniffi = "=0.31.2"` via the workspace manifest, sets `crate-type = ["lib", "cdylib", "staticlib"]`, configures `uniffi.toml` with `async_runtime = "tokio"`, and embeds `src/bin/uniffi-bindgen.rs` so codegen never depends on a globally installed CLI.
- Running `python3 scripts/codegen.py` executes:
  1. `scripts/generate/runtime_bindings.py`: builds the host release `cdylib`, resolves the artifact path via `cargo metadata`, runs the workspace `uniffi-bindgen` binary to emit Swift sources into `packages/runtime/swift/omnidrop_runtime/Sources/omnidrop_runtime/Generated/`, deploys `omnidrop_runtimeFFI.h` and `module.modulemap` into `Sources/omnidrop_runtimeFFI/include/`, and **strips Apple Clang-only `use ...` lines** from `module.modulemap` so non-Apple Swift toolchains can compile `omnidrop_runtimeFFI`.
  2. `scripts/format.py`: runs `cargo fmt --all` and `swift-format` (or `swift format`).
- Never hand-edit generated files under `packages/runtime/swift/omnidrop_runtime/Sources/`.

### FFI Threading & Boundary Discipline

- All network I/O, discovery, E2E cryptography, file staging, and state transitions run on Tokio inside `omnidrop-engine`; Swift never blocks `MainActor`.
- Raw FFI imports are isolated behind `#if canImport(omnidrop_runtimeFFI)` inside thin `@MainActor` client bridges (`Shared/Runtime/`).
- High-frequency progress events are coalesced inside `omnidrop-engine` (`transfer.progress` throttled to ~150 ms, 1% delta, or item completion per [`specs/protocol.md`](../specs/protocol.md)); raw file chunks never cross FFI.
- Platform-specific capabilities (such as OS Keychain hooks or native platform probes where required) are injected into Rust via UniFFI callback interfaces rather than adding platform UI dependencies to `crates/`.

---

## 5. Multi-Platform Builds, CrossSwift & macOS Sandbox Notes

`packages/runtime/swift/omnidrop_runtime/Package.swift` intentionally declares **no binary library paths**. Each client target compiles and links only its active native binary slice:

| Client | Platform | Toolchain | Native Rust Artifact | Build & Packaging Notes |
| --- | --- | --- | --- | --- |
| `apps/desktop` | **macOS** | Apple `xcodebuild` | `apps/desktop/.build/runtime/libomnidrop_desktop_runtime.dylib` | `apps/desktop/scripts/build_runtime.py` prepends `~/.cargo/bin` & Homebrew to `PATH`, builds active archs (`dev` for Debug, `[profile.macos-size]` + `strip -x` for Release), `lipo`s when universal, and rewrites install name to `@executable_path/../Frameworks/libomnidrop_desktop_runtime.dylib`; `embed_libraries.py` copies and codesigns into `Contents/Frameworks/`. |
| `apps/desktop` | **Windows** | `CrossXcodeBuild` (`apps/desktop/.deps/crossswift`) | `omnidrop_runtime.dll` | Same `apps/desktop/OmniDrop.xcodeproj`; bootstrap via `python3 apps/desktop/scripts/bootstrap.py --crossswift-only`. |
| `apps/desktop` | **Linux** | `CrossXcodeBuild` (`apps/desktop/.deps/crossswift`) | `libomnidrop_runtime.so` | Same `apps/desktop/OmniDrop.xcodeproj`; native binary + `$ORIGIN/lib/*.so`. |
| `apps/mobile` | **iOS** | Apple `xcodebuild` | `apps/mobile/.build/runtime/{device,simulator}/libomnidrop_runtime.a` | `apps/mobile/scripts/build_runtime.py` reads `PLATFORM_NAME`/`ARCHS`/`CONFIGURATION`, injects `CFLAGS_<target>="-isysroot <sdk>"`, folds simulator slices via `lipo`, and writes `libomnidrop_runtime.stamp`. |
| `apps/mobile` | **Android** | `CrossXcodeBuild` | `libomnidrop_runtime.so` | Same `apps/mobile/OmniDrop.xcodeproj` packaged into Gradle `jniLibs/<abi>/`. |
| `apps/mobile` | **HarmonyOS** | `CrossXcodeBuild` | `libomnidrop_runtime.so` / `libomnidrop_runtime.a` | Same `apps/mobile/OmniDrop.xcodeproj` linked into ArkUI `.hap`. |
| `apps/cli` | **macOS / Windows / Linux** | Cargo | `omnidrop` | Single static/native Rust binary embedding both CLI client and headless `daemon` host. |

### CrossSwift Portability Guards

- Guard Apple-only frameworks (`AppKit`, `UIKit`, `Security`, `os`) with `#if os(macOS)` / `#if os(iOS)` / `#if canImport(...)`.
- When CrossSwift provides a partial shim module (such as `UniformTypeIdentifiers` without full Apple `NSItemProvider` APIs), combine `#if (os(macOS) || os(iOS)) && canImport(...)` instead of bare `canImport(...)`.

### macOS App Sandbox & App Group (`group.io.dazzlabs.omnidrop`)

`apps/desktop/OmniDrop/DebugProfile.entitlements` and `Release.entitlements` currently enable `com.apple.security.app-sandbox = true` (alongside `network.client`, `network.server`, and `files.user-selected.read-write`). Because the single-instance runtime model ([`specs/core.md`](../specs/core.md) §1.1, [`specs/clients/cli.md`](../specs/clients/cli.md) §2) shares `runtime.lock`, `db.sqlite3`, and the local IPC socket between `apps/desktop` and `apps/cli` (`omnidrop` / `omnidrop daemon`), macOS builds must handle the sandbox boundary explicitly:

- **Direct / Developer ID distribution (recommended for full CLI + Drop Shelf parity)**: disable `com.apple.security.app-sandbox` and ship under Hardened Runtime (`--options runtime`). Both `apps/desktop` and `apps/cli` access the same per-user runtime/data directory and arbitrary user-chosen receive or drop paths without container isolation friction.
- **Sandboxed macOS builds (Mac App Store / current starter entitlements)**: add `com.apple.security.application-groups` containing `group.io.dazzlabs.omnidrop` so `runtime.lock`, `db.sqlite3`, and the local IPC socket resolve inside `~/Library/Group Containers/group.io.dazzlabs.omnidrop/` (keeping Unix socket `sun_path` within macOS's 104-byte limit), and persist security-scoped bookmarks for user-selected `receive_directory` paths.
- **iOS (`apps/mobile`)**: uses `group.io.dazzlabs.omnidrop` to share `LocalIdentity`, `ReceiveSettings`, and handoff queues between the main app and the future Share Extension (`io.dazzlabs.omnidrop.share` `[planned]`).

---

## 6. Runtime Internals, Local IPC & Physical Storage Schema

Full behavioral rules for runtime ownership, event delivery, error codes, and security invariants are specified in [`specs/core.md`](../specs/core.md), [`specs/adapters.md`](../specs/adapters.md), [`specs/transport.md`](../specs/transport.md), and [`specs/protocol.md`](../specs/protocol.md). This section records the concrete implementation architecture.

### 6.1 Runtime Engine Internals (`crates/engine`)

- **Single-Instance Ownership (`runtime.lock`)**: Each OS user profile permits at most one active engine process (`desktop`, `daemon`, or `cli_ephemeral`) holding an exclusive advisory OS file lock on `runtime.lock`. Attached clients (`apps/cli` Attach Mode, or `apps/desktop` attaching to an active `daemon`) connect solely through local IPC.
- **Crash Recovery Lock Invariant**: Startup recovery (`RUNTIME_INTERRUPTED` convergence of non-terminal transfers, orphan staging GC, and open `web_session_audit` expiration) runs synchronously **only** after newly acquiring `runtime.lock`, before opening discovery or local IPC. Attached clients never read `db.sqlite3` or touch staging directories directly.
- **Ordered `(epoch, seq)` Event Bus**: Every startup generates a fresh `runtime_epoch` (`epoch`) and resets `seq` to `1`. Each subscriber owns a bounded queue; `transfer.progress` updates coalesce in place per `transfer_id`, while queue overflow on critical state/security events drops stale deltas and emits an atomic `runtime.snapshot` before resuming incremental events.
- **Multi-Client Arbitration & Disconnect Semantics**:
  - Concurrent `transfer.accept` / `transfer.reject` calls from multiple `claims_incoming_ui == true` clients serialize through single-winner optimistic state checking; losing concurrent calls receive `STALE_OPERATION_REJECTED`.
  - Disconnecting a client session cancels all owned non-terminal transfers and closes owned `WebSession`s where `detach_on_disconnect == false`, plus any unsubmitted `draft` not bound via `preset_transfer_id` to a detached `WebSession`. Detached operations (`detach_on_disconnect == true`) are rejected under `cli_ephemeral` with `RUNTIME_DETACH_UNSUPPORTED`.
- **Ordered Shutdown Drain**: When a lock-owning host exits (`desktop` quit, `daemon` `runtime.shutdown`, or `cli_ephemeral` completion), the engine executes a deterministic 4-step drain: (1) broadcast `runtime.error(RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)`, (2) reject new mutating Control APIs and `runtime.attach`, (3) cancel in-flight transfers (`TRANSFER_CANCELLED_LOCAL`), clean uncommitted staging, and close active `WebSession`s, (4) disconnect clients, checkpoint SQLite WAL, and release `runtime.lock`.

### 6.2 Local-Only IPC & Permissions (`crates/transport`, `crates/storage`)

| Artifact | Location (Per-User Private Dir) | Permissions / ACL | Purpose |
| --- | --- | --- | --- |
| Private data & runtime dirs | OS user app-data / runtime dir (or App Group container when sandboxed) | `0700` (owner-only ACL on Windows) | Isolates runtime state to the current OS user |
| `runtime.lock` | Private runtime dir | `0600` (exclusive OS file lock) | Single-instance engine ownership & recovery gate |
| Local IPC endpoint | Unix domain socket `ipc.sock` (macOS/Linux); per-user Named Pipe `\\.\pipe\omnidrop-<uid>` (Windows) | `0600` / current-user SID ACL | Local-only Control API + event stream; **never** binds TCP/UDP interfaces |
| `ipc.token` | Private runtime dir | `0600` (regenerated every `epoch`) | High-entropy per-epoch bearer secret verified before `runtime.attach`; never logged |
| `runtime.json` | Private runtime dir | `0600` | Ephemeral `RuntimeInstanceInfo` (`epoch`, `owner_kind`, `pid`, `ipc_endpoint`) for client discovery |
| `db.sqlite3` (`-wal`, `-shm`) | Private data dir | `0600` | SQLite WAL persistence owned exclusively by the `runtime.lock` holder |

All source and receive filesystem paths sent across local IPC must be canonicalized to absolute paths by the caller against its own working directory; `omnidrop-engine` rejects relative paths with `INVALID_ARGUMENT`.

### 6.3 Physical Storage Schema (`crates/storage` — SQLite WAL)

`crates/storage` opens `db.sqlite3` with `PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;` and runs versioned forward migrations tracked in `meta`. Domain entity fields are defined canonically in [`specs/core.md`](../specs/core.md) §4 and [`specs/adapters.md`](../specs/adapters.md) §2; the table below documents physical tables, keys, indexes, and implementation-only columns:

| Physical Table | Primary Key & Foreign Keys | Key Indexes | Implementation-Only Columns & Persistence Notes |
| --- | --- | --- | --- |
| `meta` | `key TEXT PRIMARY KEY` | — | Stores `schema_version`, `last_runtime_epoch`, and clean-shutdown marker. |
| `local_identity` | `singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1)` | — | Stores `LocalIdentity` metadata + opaque `private_key_ref` handle (never raw private key). |
| `receive_settings` | `singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1)` | — | Persists `ReceiveSettings` scalars; adapter rows live in `protocol_adapter_configs`. |
| `protocol_adapter_configs` | `protocol TEXT PRIMARY KEY` | — | Persists per-protocol `enabled` & `require_pin` + implementation-only `pin_secret_ref TEXT` handle (never raw PIN or hash; external APIs expose only boolean `pin_configured`). |
| `trust_records` | `device_id TEXT PRIMARY KEY` | `idx_trust_records_level(trust_level)` | Strictly `omnidrop` pinned identities (`ProtocolKind = omnidrop` only); never populated for third-party adapters or `web_guest`. |
| `transfers` | `transfer_id TEXT PRIMARY KEY` | `idx_transfers_state(state)`, `idx_transfers_created_at(created_at DESC)`, `idx_transfers_dir_state(direction, state)` | Persists transfer sessions (volatile `verification_code` is memory-only and never stored). Terminal history prunes to `keep_history_limit` without touching files on disk. |
| `transfer_items` | `item_id TEXT PRIMARY KEY`; `transfer_id TEXT NOT NULL REFERENCES transfers(transfer_id) ON DELETE CASCADE` | `idx_transfer_items_transfer_id(transfer_id)` | Persists per-item metadata plus local-only `source_path` / `final_path` (never serialized to wire frames). |
| `web_session_audit` | `session_id TEXT PRIMARY KEY` | `idx_web_session_audit_state(state)` | Non-secret lifecycle audit (`mode`, `channel`, `state`, timestamps); live `session_secret_ref` and `qr_payload` remain memory-only and open rows converge to `expired` on crash recovery. |
| `idempotency_keys` | `key TEXT PRIMARY KEY` | `idx_idempotency_expires_at(expires_at)` | Implementation-only TTL cache (`operation`, `response_json`, `expires_at`) ensuring safe retries of mutating operations. |

### 6.4 OS Credential Store & Same-Volume Atomic Staging

- **OS Credential Store (`io.dazzlabs.omnidrop`)**: `crates/storage` defines a platform-agnostic credential store trait backed by Keychain (macOS/iOS), Credential Manager (Windows), Secret Service (Linux), and an in-memory mock for tests. It isolates the long-term Ed25519 identity private key (`private_key_ref`) and per-adapter receive PIN secrets (`pin_secret_ref`, e.g., `localsend`). Secrets never appear in SQLite, logs, crash dumps, Control API responses, or event payloads.
- **Same-Volume Atomic Staging**: All four protocol adapters (`omnidrop`, `localsend`, `quick_share`, `airdrop`) route incoming payloads through the shared path-confinement validator (`crates/core`) and staging pipeline (`crates/storage`). Incoming files write to `<receive_directory_applied>/.omnidrop-staging/<transfer_id>/` (`0700`) on the same filesystem, verify exact byte length and integrity (`sha256` for `omnidrop`), and atomically commit via same-volume `rename` according to `ConflictPolicy` (`auto_rename` / `overwrite` / `skip`). Rejected, cancelled, failed, or crash-recovered transfers purge all uncommitted staging artifacts while preserving already-committed items.

---

## 7. Layered Verification Strategy

| Tier | Command | Coverage |
| --- | --- | --- |
| **Rust Unit & Integration Tests** | `cargo test --workspace` | Core state machines, path confinement, crypto/framing, SQLite WAL & crash recovery, transport/IPC, adapter dedup/routing, engine Control APIs & event bus, and CLI parsing/execution. |
| **CLI Smoke Check** | `cargo run -p omnidrop-cli -- --help` | Verifies the `omnidrop` binary builds and renders the canonical `USAGE / COMMANDS / FLAGS` layout. |
| **UniFFI Codegen & Format Check** | `python3 scripts/codegen.py && python3 scripts/format.py --check` | Ensures Swift bindings, portable `module.modulemap`, `rustfmt`, and `swift-format` stay drift-free. |
| **Desktop Build (macOS)** | `xcodebuild -project apps/desktop/OmniDrop.xcodeproj -scheme OmniDrop -configuration Debug CODE_SIGNING_ALLOWED=NO build` | Builds `libomnidrop_desktop_runtime.dylib`, embeds frameworks, and compiles the macOS SwiftUI app. |
| **Mobile Build (iOS Simulator)** | `xcodebuild -project apps/mobile/OmniDrop.xcodeproj -scheme OmniDrop -configuration Debug -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build` | Builds `libomnidrop_runtime.a` simulator slice and compiles the iOS SwiftUI app. |
| **Standalone Mobile Staticlib** | `python3 apps/mobile/scripts/build_runtime.py --platform iphonesimulator --configuration Debug` | Validates on-demand iOS staticlib generation outside Xcode. |
| **CrossSwift Bootstrap (Optional)** | `python3 apps/desktop/scripts/bootstrap.py --crossswift-only` | Fetches `libnativeapi/crossswift` for Windows, Linux, Android, and HarmonyOS cross-compilation. |
