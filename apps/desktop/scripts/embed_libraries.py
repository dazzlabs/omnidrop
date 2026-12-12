#!/usr/bin/env python3
"""Embed native dylibs inside the Xcode-built OmniDrop macOS app bundle."""

from __future__ import annotations

import os
from pathlib import Path
import shutil
import subprocess

DESKTOP = Path(__file__).resolve().parents[1]
RUNTIME_DYLIB = "libomnidrop_desktop_runtime.dylib"


def run(*args: str | Path) -> None:
    subprocess.run([str(arg) for arg in args], check=True)


def codesign_item(path: Path, identity: str) -> None:
    cmd = ["codesign", "--force", "--sign", identity, "--timestamp=none"]
    if os.environ.get("ENABLE_HARDENED_RUNTIME", "").upper() == "YES" and identity != "-":
        cmd += ["--options", "runtime"]
    run(*cmd, path)


def main() -> None:
    target_build_dir = Path(os.environ["TARGET_BUILD_DIR"])
    frameworks_dir = target_build_dir / os.environ["FRAMEWORKS_FOLDER_PATH"]
    frameworks_dir.mkdir(parents=True, exist_ok=True)

    runtime_src = DESKTOP / ".build/runtime" / RUNTIME_DYLIB
    if not runtime_src.is_file():
        raise FileNotFoundError(f"Missing built Rust runtime dylib: {runtime_src}")

    bundled_runtime = frameworks_dir / RUNTIME_DYLIB
    shutil.copy2(runtime_src, bundled_runtime)

    signing_allowed = os.environ.get("CODE_SIGNING_ALLOWED", "YES").upper() != "NO"
    identity = os.environ.get("EXPANDED_CODE_SIGN_IDENTITY", "").strip()
    if signing_allowed and identity:
        codesign_item(bundled_runtime, identity)


if __name__ == "__main__":
    main()
