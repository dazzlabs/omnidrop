#!/usr/bin/env python3
"""Prepare pinned cross-platform build dependencies for OmniDrop desktop."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess

DESKTOP = Path(__file__).resolve().parents[1]

CROSS_SWIFTUI_REVISION = "76a98c379561db2811c971ffdd14410764617451"
CROSS_SWIFTUI_URL = "https://github.com/libnativeapi/crossswift.git"


def run(*args: str | Path, env: dict[str, str] | None = None) -> None:
    subprocess.run([str(arg) for arg in args], cwd=DESKTOP, check=True, env=env)


def checkout(name: str, url: str, revision: str) -> Path:
    path = DESKTOP / ".deps" / name
    if not (path / ".git").is_dir():
        path.mkdir(parents=True, exist_ok=True)
        run("git", "init", path)
        run("git", "-C", path, "remote", "add", "origin", url)
    else:
        run("git", "-C", path, "remote", "set-url", "origin", url)

    current = subprocess.run(
        ["git", "-C", str(path), "rev-parse", "--verify", "HEAD"],
        text=True,
        capture_output=True,
    )
    if current.stdout.strip() != revision:
        run("git", "-C", path, "fetch", "--depth", "1", "origin", revision)
        run("git", "-C", path, "checkout", "--force", "--detach", revision)
    return path


def prepare_crossswift() -> Path:
    if external := os.environ.get("CROSS_SWIFTUI_PATH"):
        crossswift = Path(external).resolve()
    else:
        crossswift = checkout("crossswift", CROSS_SWIFTUI_URL, CROSS_SWIFTUI_REVISION)
    if not (crossswift / "Package.swift").is_file():
        raise FileNotFoundError(f"SwiftPM dependency has no Package.swift: {crossswift}")
    return crossswift


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--crossswift-only",
        action="store_true",
        help="Checkout only CrossSwift (libnativeapi/crossswift).",
    )
    parser.add_argument(
        "--skip-crossswift",
        action="store_true",
        help="Skip checking out CrossSwift (sufficient for native Apple Xcode builds).",
    )
    args = parser.parse_args()

    if args.skip_crossswift and not args.crossswift_only:
        return
    prepare_crossswift()


if __name__ == "__main__":
    main()
