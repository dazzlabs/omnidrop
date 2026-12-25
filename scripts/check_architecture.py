#!/usr/bin/env python3
"""Enforce DazzDrop architectural invariants across Rust, Swift, and docs/specs.

Run from anywhere:
    python3 scripts/check_architecture.py
"""

from __future__ import annotations

from pathlib import Path
import re
import sys
import tomllib

REPO_ROOT = Path(__file__).resolve().parents[1]

SKIP_DIRS = {
    ".git",
    ".build",
    ".deps",
    "DerivedData",
    "build",
    "dist",
    "node_modules",
    "target",
}

SWIFT_TOP_LEVEL_LAYERS = {"App", "Scenes", "Features", "Shared"}
SWIFT_ALLOWED_NON_CODE_DIRS = {"Assets.xcassets", "Resources", "Preview Content"}


def rel(path: Path) -> str:
    return path.relative_to(REPO_ROOT).as_posix()


def iter_files(root: Path, *, suffixes: tuple[str, ...] | None = None) -> list[Path]:
    if not root.exists():
        return []
    matches: list[Path] = []
    for path in sorted(root.rglob("*")):
        if any(part in SKIP_DIRS for part in path.relative_to(REPO_ROOT).parts):
            continue
        if not path.is_file():
            continue
        if suffixes is not None and path.suffix not in suffixes:
            continue
        matches.append(path)
    return matches


def collect_cargo_dep_names(manifest: dict) -> set[str]:
    names: set[str] = set()

    def add_section(section: object) -> None:
        if not isinstance(section, dict):
            return
        for key, value in section.items():
            names.add(str(key))
            if isinstance(value, dict) and isinstance(value.get("package"), str):
                names.add(value["package"])

    for key in ("dependencies", "dev-dependencies", "build-dependencies"):
        add_section(manifest.get(key))

    targets = manifest.get("target")
    if isinstance(targets, dict):
        for target_cfg in targets.values():
            if isinstance(target_cfg, dict):
                for key in ("dependencies", "dev-dependencies", "build-dependencies"):
                    add_section(target_cfg.get(key))
    return names


def check_rust_dependency_dag(errors: list[str]) -> None:
    forbidden_deps: dict[str, tuple[str, ...]] = {
        "crates/core/Cargo.toml": (
            "dazzdrop-protocol",
            "dazzdrop-storage",
            "dazzdrop-transport",
            "dazzdrop-adapters",
            "dazzdrop-engine",
            "dazzdrop_runtime",
            "tokio",
            "rusqlite",
            "uniffi",
        ),
        "crates/protocol/Cargo.toml": (
            "dazzdrop-storage",
            "dazzdrop-transport",
            "dazzdrop-adapters",
            "dazzdrop-engine",
            "dazzdrop_runtime",
        ),
        "crates/storage/Cargo.toml": (
            "dazzdrop-protocol",
            "dazzdrop-transport",
            "dazzdrop-adapters",
            "dazzdrop-engine",
            "dazzdrop_runtime",
        ),
        "crates/transport/Cargo.toml": (
            "dazzdrop-adapters",
            "dazzdrop-engine",
            "dazzdrop_runtime",
        ),
        "crates/adapters/Cargo.toml": (
            "dazzdrop-engine",
            "dazzdrop_runtime",
        ),
        "crates/engine/Cargo.toml": (
            "dazzdrop_runtime",
        ),
    }
    for manifest_rel, disallowed in forbidden_deps.items():
        manifest_path = REPO_ROOT / manifest_rel
        if not manifest_path.is_file():
            errors.append(f"[rust-dag] missing manifest `{manifest_rel}`")
            continue
        parsed = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        declared = collect_cargo_dep_names(parsed)
        for dep in disallowed:
            if dep in declared:
                errors.append(
                    f"[rust-dag] {manifest_rel} must not depend on `{dep}`"
                )


def check_swift_apple_import_guards(root: Path, frameworks: tuple[str, ...], errors: list[str]) -> None:
    """Verify Apple-only framework imports sit inside `#if os(...)` / `#if canImport(...)` guards."""
    fw_re = re.compile(rf"^import\s+({'|'.join(frameworks)})\b")
    for swift_file in iter_files(root, suffixes=(".swift",)):
        guard_stack: list[bool] = []
        for lineno, raw_line in enumerate(
            swift_file.read_text(encoding="utf-8").splitlines(), start=1
        ):
            line = raw_line.strip()
            if_match = re.match(r"^#if\s+(.+)$", line)
            if if_match:
                cond = if_match.group(1)
                is_guard = bool(
                    re.search(r"\bos\s*\(\s*(macOS|iOS)\s*\)", cond)
                    or re.search(rf"\bcanImport\s*\(\s*({'|'.join(frameworks)})\s*\)", cond)
                )
                guard_stack.append(is_guard)
                continue
            elseif_match = re.match(r"^#elseif\s+(.+)$", line)
            if elseif_match and guard_stack:
                cond = elseif_match.group(1)
                guard_stack[-1] = bool(
                    re.search(r"\bos\s*\(\s*(macOS|iOS)\s*\)", cond)
                    or re.search(rf"\bcanImport\s*\(\s*({'|'.join(frameworks)})\s*\)", cond)
                )
                continue
            if re.match(r"^#else\b", line) and guard_stack:
                guard_stack[-1] = False
                continue
            if re.match(r"^#endif\b", line) and guard_stack:
                guard_stack.pop()
                continue

            if fw_re.match(line) and not any(guard_stack):
                errors.append(
                    f"[swift-portability] {rel(swift_file)}:{lineno} imports Apple-only framework outside `#if os(...)` / `#if canImport(...)` guard"
                )


def check_swift_layering_and_invariants(errors: list[str]) -> None:
    mobile_root = REPO_ROOT / "apps/mobile/DazzDrop"
    desktop_root = REPO_ROOT / "apps/desktop/DazzDrop"

    for client_root in (mobile_root, desktop_root):
        if not client_root.is_dir():
            continue
        for child in sorted(client_root.iterdir()):
            if not child.is_dir():
                continue
            if child.name in SWIFT_TOP_LEVEL_LAYERS:
                continue
            if child.name in SWIFT_ALLOWED_NON_CODE_DIRS or child.name.endswith(".lproj"):
                continue
            errors.append(
                f"[swift-layering] {rel(child)} is outside allowed top-level layers {sorted(SWIFT_TOP_LEVEL_LAYERS)}"
            )

        for gitkeep in sorted(client_root.rglob(".gitkeep")):
            errors.append(
                f"[xcode-sync] {rel(gitkeep)} must not exist inside PBXFileSystemSynchronizedRootGroup"
            )

    # Mobile client enforces strict no-Components, no-flat-Scenes, and pure vector MobileIcon usage.
    if mobile_root.is_dir():
        for components_dir in sorted(p for p in mobile_root.rglob("Components") if p.is_dir()):
            errors.append(
                f"[swift-layering] {rel(components_dir)} is forbidden (use Views/, Dialogs/, Tabs/, or Shared/Views/)"
            )

        scenes_dir = mobile_root / "Scenes"
        if scenes_dir.is_dir():
            for scene_child in sorted(scenes_dir.iterdir()):
                if scene_child.is_file() and scene_child.suffix == ".swift":
                    errors.append(
                        f"[swift-layering] {rel(scene_child)} must live inside a Scene subfolder (e.g. Scenes/Root/Views/)"
                    )
                elif scene_child.is_dir():
                    for direct_swift in sorted(scene_child.glob("*.swift")):
                        errors.append(
                            f"[swift-layering] {rel(direct_swift)} must live inside Views/, Dialogs/, Tabs/, or Store/"
                        )

        for swift_file in iter_files(mobile_root, suffixes=(".swift",)):
            if swift_file.name == "MobileIcon.swift":
                continue
            text = swift_file.read_text(encoding="utf-8")
            for lineno, line in enumerate(text.splitlines(), start=1):
                if "Image(systemName:" in line or re.search(r"\bLabel\s*\([^)]*systemImage\s*:", line):
                    errors.append(
                        f"[mobile-icons] {rel(swift_file)}:{lineno} must use MobileIcon / MobileSymbol instead of raw SF Symbols"
                    )
                if swift_file.name == "DeveloperToolsSheetView.swift" and "LocaleKeys." in line:
                    errors.append(
                        f"[devtools-i18n] {rel(swift_file)}:{lineno} Developer Tools must remain English-only (no LocaleKeys)"
                    )

        check_swift_apple_import_guards(
            mobile_root,
            ("UIKit", "CoreImage", "AppKit", "Security"),
            errors,
        )

    if desktop_root.is_dir():
        check_swift_apple_import_guards(
            desktop_root,
            ("AppKit", "UIKit", "Security"),
            errors,
        )


def check_hygiene(errors: list[str]) -> None:
    forbidden_patterns = (
        ("beyondtranslate", re.compile(r"beyondtranslate", re.IGNORECASE)),
        ("biyi_pro", re.compile(r"biyi_pro", re.IGNORECASE)),
        ("DazzCal", re.compile(r"dazzcal", re.IGNORECASE)),
    )
    scan_roots = (
        REPO_ROOT / "specs",
        REPO_ROOT / "docs",
        REPO_ROOT / "crates",
        REPO_ROOT / "packages",
        REPO_ROOT / "apps",
        REPO_ROOT / "scripts",
    )
    text_suffixes = (
        ".rs",
        ".swift",
        ".md",
        ".yaml",
        ".yml",
        ".toml",
        ".json",
        ".py",
    )
    for root in scan_roots:
        for path in iter_files(root, suffixes=text_suffixes):
            if path.resolve() == Path(__file__).resolve():
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            for label, pattern in forbidden_patterns:
                if pattern.search(text):
                    for lineno, line in enumerate(text.splitlines(), start=1):
                        if pattern.search(line):
                            errors.append(
                                f"[hygiene] {rel(path)}:{lineno} contains forbidden external reference `{label}`"
                            )


def main() -> int:
    errors: list[str] = []
    checks = [
        ("Rust dependency DAG", check_rust_dependency_dag),
        ("Swift layering & portability invariants", check_swift_layering_and_invariants),
        ("Repository hygiene", check_hygiene),
    ]
    for label, check in checks:
        before = len(errors)
        check(errors)
        delta = len(errors) - before
        status = "PASS" if delta == 0 else f"FAIL ({delta})"
        print(f"  [{status}] {label}")

    if errors:
        print("\nArchitecture check failures:", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1

    print("\nAll architecture checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
