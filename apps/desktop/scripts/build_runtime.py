#!/usr/bin/env python3
"""Build libomnidrop_desktop_runtime.dylib for macOS Xcode builds."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess

DESKTOP = Path(__file__).resolve().parents[1]
ROOT = DESKTOP.parents[1]
RUST_MANIFEST = ROOT / "packages/runtime/rust/Cargo.toml"
DYLIB_NAME = "libomnidrop_desktop_runtime.dylib"
INSTALL_NAME = f"@executable_path/../Frameworks/{DYLIB_NAME}"


def ensure_tool_paths(env: dict[str, str]) -> None:
    extras = [
        str(Path.home() / ".cargo/bin"),
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    current = env.get("PATH", "").split(os.pathsep)
    prefix = [entry for entry in extras if entry not in current]
    if prefix:
        env["PATH"] = os.pathsep.join(prefix + current)


def run(*args: str | Path, capture: bool = False, env: dict[str, str] | None = None) -> str:
    result = subprocess.run(
        [str(arg) for arg in args],
        cwd=ROOT,
        check=True,
        env=env,
        text=True,
        stdout=subprocess.PIPE if capture else None,
    )
    return result.stdout.strip() if capture else ""


def build_slice(arch: str, profile: str, env: dict[str, str]) -> Path:
    triple = {"arm64": "aarch64", "x86_64": "x86_64"}[arch] + "-apple-darwin"
    run(
        "cargo",
        "build",
        "--manifest-path",
        RUST_MANIFEST,
        "--lib",
        "--target",
        triple,
        "--profile",
        profile,
        env=env,
    )
    metadata = run(
        "cargo",
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
        RUST_MANIFEST,
        capture=True,
        env=env,
    )
    target_dir = Path(json.loads(metadata)["target_directory"])
    profile_dir = "debug" if profile == "dev" else profile
    return target_dir / triple / profile_dir / "libomnidrop_runtime.dylib"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--configuration",
        default=os.environ.get("CONFIGURATION", "Debug"),
    )
    parser.add_argument(
        "--archs",
        default=os.environ.get("ARCHS", ""),
    )
    args = parser.parse_args()

    env = dict(os.environ)
    ensure_tool_paths(env)
    env.setdefault("CARGO_NET_GIT_FETCH_WITH_CLI", "true")
    env["MACOSX_DEPLOYMENT_TARGET"] = "13.0"
    env["SDKROOT"] = run("xcrun", "--sdk", "macosx", "--show-sdk-path", capture=True, env=env)

    config = args.configuration.lower()
    profile = "dev" if config == "debug" else "macos-size"

    requested_archs = [arch for arch in args.archs.split() if arch in {"arm64", "x86_64"}]
    if not requested_archs:
        requested_archs = [platform.machine()]

    slices = [build_slice(arch, profile, env) for arch in requested_archs]

    staging = DESKTOP / ".build/runtime"
    staging.mkdir(parents=True, exist_ok=True)
    dylib = staging / DYLIB_NAME

    if len(slices) == 1:
        shutil.copy2(slices[0], dylib)
    else:
        run("lipo", "-create", *slices, "-output", dylib, env=env)

    run("install_name_tool", "-id", INSTALL_NAME, dylib, env=env)
    if profile != "dev":
        run("strip", "-x", dylib, env=env)

    print(f"[build_runtime] Staged {dylib} ({', '.join(requested_archs)}, {profile})")


if __name__ == "__main__":
    main()
