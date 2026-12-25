#!/usr/bin/env python3
"""Build libdazzdrop_runtime.a for iOS Xcode builds."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

MOBILE = Path(__file__).resolve().parents[1]
ROOT = MOBILE.parents[1]
RUST_MANIFEST = ROOT / "packages/runtime/rust/Cargo.toml"
FFI_HEADER = (
    ROOT
    / "packages/runtime/swift/dazzdrop_runtime/Sources/dazzdrop_runtimeFFI/include/dazzdrop_runtimeFFI.h"
)
BUILD_DIR = MOBILE / ".build/runtime"
LIB_NAME = "libdazzdrop_runtime.a"

DEVICE_TARGET = "aarch64-apple-ios"
SIMULATOR_ARCH_TARGETS = {
    "arm64": "aarch64-apple-ios-sim",
    "x86_64": "x86_64-apple-ios",
}
IPHONEOS_DEPLOYMENT_TARGET = "17.0"


def ensure_tool_paths(env: dict[str, str]) -> None:
    extras = [
        str(Path.home() / ".cargo/bin"),
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    current = [entry for entry in env.get("PATH", "").split(os.pathsep) if entry]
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


def cargo_target_dir(env: dict[str, str]) -> Path:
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
    return Path(json.loads(metadata)["target_directory"])


def build_slice(target: str, profile: str, target_dir: Path, base_env: dict[str, str]) -> Path:
    sdk = "iphonesimulator" if target in SIMULATOR_ARCH_TARGETS.values() else "iphoneos"
    sdk_path = run("xcrun", "--sdk", sdk, "--show-sdk-path", capture=True, env=base_env)

    env = dict(base_env)
    normalized_target = target.replace("-", "_")
    env[f"CFLAGS_{target}"] = f"-isysroot {sdk_path}"
    env[f"CFLAGS_{normalized_target}"] = f"-isysroot {sdk_path}"
    env["IPHONEOS_DEPLOYMENT_TARGET"] = IPHONEOS_DEPLOYMENT_TARGET

    run(
        "cargo",
        "build",
        "--manifest-path",
        RUST_MANIFEST,
        "--lib",
        "--target",
        target,
        "--profile",
        profile,
        env=env,
    )
    profile_dir = "debug" if profile == "dev" else profile
    return target_dir / target / profile_dir / LIB_NAME


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--platform",
        default=os.environ.get("PLATFORM_NAME", ""),
    )
    parser.add_argument(
        "--configuration",
        default=os.environ.get("CONFIGURATION", "Debug"),
    )
    parser.add_argument(
        "--archs",
        default=os.environ.get("ARCHS", ""),
    )
    args = parser.parse_args()

    if not FFI_HEADER.exists():
        print(
            "Missing generated Swift FFI headers. Run `python3 scripts/codegen.py` first.",
            file=sys.stderr,
        )
        raise SystemExit(1)

    env = dict(os.environ)
    ensure_tool_paths(env)
    env.setdefault("CARGO_NET_GIT_FETCH_WITH_CLI", "true")

    platform_name = args.platform.strip() or "iphoneos"
    config = (args.configuration or "Debug").lower()
    profile = "dev" if config == "debug" else "release"

    is_simulator = platform_name.startswith("iphonesimulator")
    if is_simulator:
        requested_archs = [arch for arch in args.archs.split() if arch in SIMULATOR_ARCH_TARGETS]
        if not requested_archs:
            requested_archs = ["arm64", "x86_64"]
        targets = [SIMULATOR_ARCH_TARGETS[arch] for arch in requested_archs]
        output = BUILD_DIR / "simulator" / LIB_NAME
    else:
        targets = [DEVICE_TARGET]
        output = BUILD_DIR / "device" / LIB_NAME

    target_dir = cargo_target_dir(env)
    slices = [build_slice(target, profile, target_dir, env) for target in targets]

    output.parent.mkdir(parents=True, exist_ok=True)
    if len(slices) == 1:
        shutil.copy2(slices[0], output)
    else:
        run("lipo", "-create", *slices, "-output", output, env=env)

    stamp = BUILD_DIR / platform_name / "libdazzdrop_runtime.stamp"
    stamp.parent.mkdir(parents=True, exist_ok=True)
    stamp.write_text("ok\n", encoding="utf-8")

    print(f"[build_runtime] Staged {output} ({', '.join(targets)}, {profile})")


if __name__ == "__main__":
    main()
