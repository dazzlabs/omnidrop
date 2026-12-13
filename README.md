# OmniDrop

OmniDrop (`omnidrop.dazzlabs.io`) is a local-first, multi-protocol cross-device drop system for files, directories, text, links, and explicit clipboard snapshots.

- **Multi-Protocol Interoperability**: Built around the native **OmniDrop Protocol** (`omnidrop` — LAN-direct first, zero-knowledge real-time encrypted relay fallback, key-pinned trust, desktop Drop Shelf, and clientless browser sessions) with pluggable adapters for **LocalSend**, **Quick Share**, and **AirDrop**, unified behind deterministic device deduplication and strict security boundaries.
- **Every Surface, One Engine**: Powered by a shared 6-crate Rust runtime engine (`crates/`) driving a single Rust **CLI + headless daemon** (`apps/cli`), native SwiftUI **Desktop** (macOS + CrossSwift Windows/Linux) and **Mobile** (iOS + CrossSwift Android/HarmonyOS) clients via UniFFI (`packages/runtime/`), and a **clientless Web guest** (`apps/web` `[planned]`).
- **No Accounts, No Cloud Storage**: Device identities and trust pins stay local; the optional relay (`apps/relay` `[planned]`) forwards end-to-end encrypted streams in memory only.

## Documentation

- **Product & Protocol Specifications**: [`specs/README.md`](specs/README.md) ([`core.md`](specs/core.md) · [`adapters.md`](specs/adapters.md) · [`transport.md`](specs/transport.md) · [`protocol.md`](specs/protocol.md) · [`clients/desktop.md`](specs/clients/desktop.md) · [`clients/cli.md`](specs/clients/cli.md) · [`clients/mobile.md`](specs/clients/mobile.md) · [`clients/web.md`](specs/clients/web.md))
- **Engineering Architecture**: [`docs/architecture.md`](docs/architecture.md)
- **Agent & Contributor Conventions**: [`AGENTS.md`](AGENTS.md)

## Repository Layout

```text
omnidrop/
├── Cargo.toml                           # Rust workspace manifest
├── AGENTS.md                            # Coding-agent rules & invariants
├── specs/                               # Implementation-agnostic product & protocol specs
├── docs/architecture.md                 # Engineering architecture, crate DAG & build pipelines
├── crates/
│   ├── core/                            # Pure domain model, 65 ErrorCodes, state machines, path confinement
│   ├── protocol/                        # Wire framing, E2E AEAD/pairing crypto, Control API & event DTOs
│   ├── storage/                         # SQLite WAL persistence, credential store trait, atomic staging, runtime.lock
│   ├── transport/                       # LAN discovery/direct, relay client, WebSession endpoint, local IPC
│   ├── adapters/                        # Multi-protocol adapter registry (omnidrop, localsend, quick_share, airdrop)
│   └── engine/                          # Single-instance local runtime engine, event bus & arbitration
├── packages/runtime/
│   ├── rust/                            # UniFFI bridge (omnidrop_runtime) + embedded uniffi-bindgen
│   └── swift/omnidrop_runtime/          # Shared local SwiftPM package (generated Swift + portable C ABI)
├── apps/
│   ├── cli/                             # Developer CLI + embedded headless daemon (omnidrop)
│   ├── desktop/                         # Native macOS SwiftUI Xcode project (+ CrossSwift Win/Linux)
│   ├── mobile/                          # Native iOS SwiftUI Xcode project (+ CrossSwift Android/HarmonyOS)
│   ├── relay/                           # [planned] Stateless zero-knowledge relay service
│   └── web/                             # [planned] Clientless browser guest UI
└── scripts/                             # Codegen (codegen.py) and formatting (format.py)
```

## Quick Start

```bash
# Run Rust workspace tests
cargo test --workspace

# Inspect the developer CLI
cargo run -p omnidrop-cli -- --help

# Regenerate UniFFI Swift bindings and verify formatting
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
