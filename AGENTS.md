# AGENTS.md — DazzDrop

DazzDrop (`dazzdrop.dazzlabs.io`) is a multi-protocol cross-device drop system (DazzDrop Protocol, LocalSend, Quick Share, AirDrop) built on a 6-crate Rust core/engine workspace, a single Rust CLI + embedded headless daemon (`apps/cli`), a UniFFI bridge (`packages/runtime/rust`, `uniffi = "=0.31.2"`), and native SwiftUI desktop/mobile Xcode projects cross-compiled via `libnativeapi/crossswift` (`CrossXcodeBuild`).

## Repository Layout

```text
dazzdrop/
├── Cargo.toml                           # Rust workspace root (pinned uniffi + macos-size profile)
├── specs/                               # Implementation-agnostic product, adapter, transport & protocol specs
├── docs/architecture.md                 # Tech stack, crate DAG, FFI codegen, IPC & physical SQLite schema
├── crates/
│   ├── core/                            # dazzdrop-core: entities, enums, 65 ErrorCodes, state machines, path confinement, ProtocolAdapter trait
│   ├── protocol/                        # dazzdrop-protocol: wire framing, E2E AEAD/pairing crypto, 41 Control API & 16 event DTOs
│   ├── storage/                         # dazzdrop-storage: SQLite WAL, OS credential store trait, atomic staging, runtime.lock recovery
│   ├── transport/                       # dazzdrop-transport: LAN discovery/direct, relay client, WebSession endpoint, local IPC
│   ├── adapters/                        # dazzdrop-adapters: adapter registry, deterministic dedup, dazzdrop/localsend/quick_share/airdrop
│   └── engine/                          # dazzdrop-engine: local runtime engine, (epoch, seq) event bus, arbitration, detach & shutdown drain
├── packages/runtime/
│   ├── rust/                            # dazzdrop_runtime: UniFFI bridge + embedded uniffi-bindgen
│   └── swift/dazzdrop_runtime/          # Shared decoupled SwiftPM bindings (dazzdrop-runtime)
├── apps/
│   ├── cli/                             # dazzdrop-cli (bin: dazzdrop): noun+verb CLI + dazzdrop daemon
│   ├── desktop/                         # macOS SwiftUI Xcode 16 project (+ CrossSwift Win/Linux)
│   ├── mobile/                          # iOS SwiftUI Xcode 16 project (+ CrossSwift Android/HarmonyOS)
│   ├── relay/                           # [planned] Stateless zero-knowledge relay service
│   └── web/                             # [planned] Clientless browser guest UI
└── scripts/                             # codegen.py, format.py, check_architecture.py, check_i18n.py, generate_phosphor_icons.py, generate/{runtime_bindings,locale_keys}.py
```

## Specs & Architecture First

- Read [`specs/README.md`](specs/README.md) before changing domain behavior, adapter rules, wire framing, Control APIs, error codes, or client flows, and [`docs/architecture.md`](docs/architecture.md) for concrete crate boundaries, storage schema, and build pipelines.
- Keep `specs/` implementation-agnostic, schedule-free, and free of unrelated external projects; update affected specs alongside behavioral or protocol changes.
- Never duplicate domain field catalogs from `specs/` into `docs/` or `AGENTS.md` — link instead.

## Core Conventions & Invariants

- **Canonical Identifiers**:
  - Domain / default relay: `dazzdrop.dazzlabs.io` (`_dazzdrop._tcp.local.`, URL scheme `dazzdrop://`).
  - Bundle IDs & containers: `io.dazzlabs.dazzdrop` (macOS/iOS app), `io.dazzlabs.dazzdrop.tests` (iOS tests), `group.io.dazzlabs.dazzdrop` (App Group), `io.dazzlabs.dazzdrop` (OS credential namespace).
  - SwiftPM product/modules: product `dazzdrop-runtime`, Swift module `dazzdrop_runtime`, C FFI module `dazzdrop_runtimeFFI`.
- **Strict Rust Crate DAG & FFI Hygiene**:
  - Enforce acyclic layering: `core` <- `protocol`/`storage` <- `transport` <- `adapters` <- `engine` <- `apps/cli` & `packages/runtime/rust`.
  - Keep `crates/core` completely free of UI, networking, async runtime, and OS-specific dependencies.
  - Expose Swift FFI boundaries strictly through `packages/runtime/rust`; never leak raw FFI types into `crates/`.
- **Decoupled SwiftPM, Codegen & CrossSwift Portability**:
  - Never hardcode native binary paths in `packages/runtime/swift/dazzdrop_runtime/Package.swift`; each client links its active target binary (`libdazzdrop_desktop_runtime.dylib`, `libdazzdrop_runtime.a`, `libdazzdrop_runtime.so`, `dazzdrop_runtime.dll`).
  - Never hand-edit generated files under `packages/runtime/swift/dazzdrop_runtime/Sources/` or generated `LocaleKeys.swift` files under `apps/{desktop,mobile}/DazzDrop/Shared/Localization/`. After changing any `#[uniffi::export]` item or `en.lproj/Localizable.strings`, run `python3 scripts/codegen.py`.
  - Keep `module.modulemap` stripped of Apple-only `use ...` lines (handled by `scripts/generate/runtime_bindings.py`).
  - Guard Apple-only Swift APIs (`AppKit`, `UIKit`, `Security`, `os`) with `#if os(...)` / `#if canImport(...)` (use `#if (os(macOS) || os(iOS)) && canImport(...)` when CrossSwift ships partial shims).
  - Be mindful of macOS App Sandbox entitlements (`apps/desktop/DazzDrop/{DebugProfile,Release}.entitlements`) when touching local IPC or App Group paths (`group.io.dazzlabs.dazzdrop`; see [`docs/architecture.md`](docs/architecture.md) §5).
- **Native Client Layering**:
  - Organize `apps/desktop/DazzDrop/` and `apps/mobile/DazzDrop/` into `App/`, `Scenes/`, `Features/`, and `Shared/`. Do not create generic `Components/` directories anywhere in native clients — use SwiftUI-native `Views/` (plus `Dialogs/` for modal sheets/dialogs and `Tabs/` for settings tabs) inside `Scenes/*/` and `Features/*/`, and lift cross-scene/cross-feature views into `Shared/Views/`.
  - Keep developer/simulation tools English-only behind 10 taps on Settings → About → Version rather than exposing mock controls in production surfaces (never reference `LocaleKeys.` in `DeveloperToolsSheetView.swift`).
  - Maintain native 7-locale `.lproj/{Localizable,InfoPlist}.strings` catalogs (`en`, `zh-Hans`, `zh-Hant`, `ja`, `ko`, `es`, `fr`) directly under `apps/desktop/DazzDrop/Resources/` and `apps/mobile/DazzDrop/`; translate the product name as `全向投送` in `zh-Hans`/`zh-Hant` and `DazzDrop` in other locales, and validate parity with `python3 scripts/check_i18n.py`.
  - Never place `.gitkeep` files inside Xcode `PBXFileSystemSynchronizedRootGroup` folders.
- **Security & Single-Instance Runtime Invariants**:
  - Never store raw private keys, session keys, or plaintext/hashed PINs in SQLite, config files, logs, events, or wire payloads; keep secrets strictly in the OS credential store (`io.dazzlabs.dazzdrop`) or volatile memory.
  - Only the exclusive `runtime.lock` owner may write `db.sqlite3`, manipulate staging files, or run crash recovery (`RUNTIME_INTERRUPTED`). Attached clients must use local-only IPC (never TCP/UDP) with per-epoch token auth and canonicalized absolute paths.
  - Route all 4 protocol adapters through the unified path-confinement, symlink-rejection, and same-volume atomic staging pipeline. Never silently downgrade across protocols, auto-accept third-party protocols, or create `TrustRecord` entries for non-`dazzdrop` endpoints.

## Common Commands

```bash
# Rust workspace tests & CLI smoke check
cargo test --workspace
cargo run -p dazzdrop-cli -- --help

# Regenerate UniFFI bindings + LocaleKeys, check architecture/i18n invariants, and verify Rust + Swift formatting
python3 scripts/codegen.py
python3 scripts/check_architecture.py
python3 scripts/check_i18n.py
python3 scripts/format.py --check

# Desktop (macOS) & Mobile (iOS Simulator) builds
xcodebuild -project apps/desktop/DazzDrop.xcodeproj -scheme DazzDrop -configuration Debug CODE_SIGNING_ALLOWED=NO build
xcodebuild -project apps/mobile/DazzDrop.xcodeproj -scheme DazzDrop -configuration Debug -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build

# Standalone iOS runtime staticlib & optional CrossSwift checkout
python3 apps/mobile/scripts/build_runtime.py --platform iphonesimulator --configuration Debug
python3 apps/desktop/scripts/bootstrap.py --crossswift-only
```

## GitHub Issue & PR Templates

Write **all issue and PR titles and bodies in English**, including draft PRs. Use the current repository templates whether creating through GitHub, the CLI, or the API.

- **Issues** — Choose the form that best matches the primary purpose. Complete every required field and all applicable optional fields. Keep affected areas, platforms, and suggested priority consistent with the labels applied to the issue.
  - [Bug report](.github/ISSUE_TEMPLATE/01-bug.yml) for unexpected behavior, crashes, or failed transfers.
  - [Feature request](.github/ISSUE_TEMPLATE/02-enhancement.yml) for new features or improvements.
  - [Documentation issue](.github/ISSUE_TEMPLATE/03-documentation.yml) for missing, incorrect, or outdated guidance.
  - [Specification change](.github/ISSUE_TEMPLATE/04-spec.yml) for proposed changes to product or system contracts.
- **PRs** — Fill out the [PR template](.github/pull_request_template.md). Explain the change and its purpose, link related issues when applicable, report verification results and gaps, and check only completed items.
- **CLI and API** — When supplying a body directly, use the selected issue form's field labels as Markdown headings in form order, or fill in the PR template's sections and checklist. Apply the corresponding GitHub labels separately.

## GitHub Issue & PR Labels

Apply labels when creating **every issue and PR**, including draft PRs. Choose issue labels from the affected behavior and acceptance criteria. For a PR, start with the linked issues and adjust the labels to match the actual changes.

Reuse the [repository labels](https://github.com/dazzlabs/dazzdrop/labels) as written. Preserve GitHub defaults. Custom categories use lowercase `category:value` names with hyphens between words. Keep `security` and `spec` as standalone labels. Track releases with GitHub Milestones.

- **Type** — Use GitHub defaults such as `bug`, `enhancement`, `documentation`, and `accessibility` where applicable. Add `spec` for product or system specification changes and `security` for security or privacy boundaries.
- **Priority** — Assign one priority to each backlog issue. Use `priority:p0` for blockers or critical work, `priority:p1` for high priority, `priority:p2` for medium priority, and `priority:p3` for low priority or nice-to-have improvements. Carry the relevant issue priority onto its PR. Use at most one priority per PR.
- **Area** — Include every directly affected module. Map `crates/<name>` to `area:core`, `area:protocol`, `area:storage`, `area:transport`, `area:adapters`, or `area:engine`. Use `area:runtime` for the UniFFI bridge and Swift bindings in `packages/runtime`. Use the client labels below for app changes.
- **Platform** — Combine area and platform labels whenever both apply. Select all affected targets across clients. For platform-specific changes, select only the relevant targets. Omit platform labels for platform-independent work such as repository housekeeping.

| Client area | Platform labels for changes affecting the whole client |
| --- | --- |
| `area:desktop` or `area:cli` (including the daemon) | `platform:macos`, `platform:windows`, `platform:linux` |
| `area:mobile` | `platform:ios`, `platform:android`, `platform:harmony` (HarmonyOS) |
| `area:web` | `platform:web` plus any OS explicitly targeted for browser compatibility |

For example, a macOS-only CLI crash with high priority gets `bug`, `priority:p1`, `area:cli`, and `platform:macos`.

With GitHub CLI, pass `--label` to `gh issue create` or `gh pr create`. Verify the result with `gh issue view <number> --json labels` or `gh pr view <number> --json labels`. Use `--add-label` with the corresponding edit command to fill gaps while preserving existing labels.

## Commits & PRs

- Write concise, clear imperative English commit messages (short subject line + brief body when helpful) focused on a single concern.
- Never append attribution trailers (`Co-Authored-By:`, tool/model names) to commit messages or PR descriptions.
- Never reference unrelated external projects or competitors in specs, docs, code, or commits.
