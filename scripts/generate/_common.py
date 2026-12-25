"""Shared helpers for DazzDrop code and native artifact generators."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]


def ensure_toolchain_path() -> None:
    """Ensure rustup/cargo and Homebrew binaries are on PATH for GUI builds."""
    preferred = [
        str(Path.home() / ".cargo/bin"),
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    existing = [
        entry for entry in os.environ.get("PATH", "").split(os.pathsep) if entry
    ]
    merged: list[str] = []
    for entry in [*preferred, *existing]:
        if entry not in merged:
            merged.append(entry)
    os.environ["PATH"] = os.pathsep.join(merged)


def cargo_target_dir(manifest_path: Path) -> Path:
    """Resolve the active Cargo target directory via `cargo metadata`."""
    result = subprocess.run(
        [
            "cargo",
            "metadata",
            "--no-deps",
            "--format-version=1",
            "--manifest-path",
            str(manifest_path),
        ],
        cwd=REPO_ROOT,
        check=False,
        stdout=subprocess.PIPE,
        text=True,
    )
    if result.returncode != 0:
        raise SystemExit(result.returncode)
    return Path(json.loads(result.stdout)["target_directory"])
