#!/usr/bin/env python3
"""Prepare pinned SwiftPM dependencies for DazzDrop desktop under apps/desktop/.deps."""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path

DESKTOP = Path(__file__).resolve().parents[1]
DEPS = DESKTOP / ".deps"

DAZZUI_REVISION = "1dc96c9c3ab9d8856d428e64dc29a481b8b713b3"
NATIVEAPI_REVISION = "2ec8a60abdf1ddc8e8594831ff87a934a6425947"
CROSS_SWIFTUI_REVISION = "76a98c379561db2811c971ffdd14410764617451"


@dataclass(frozen=True)
class DependencySpec:
    name: str
    rel_dest: str
    url: str
    revision: str
    env_override: str
    sibling_fallback: Path
    submodule: str | None = None


DAZZUI_SPEC = DependencySpec(
    name="dazzui",
    rel_dest="dazzlabs/dazzui",
    url="https://github.com/dazzlabs/dazzui.git",
    revision=DAZZUI_REVISION,
    env_override="DAZZDROP_DAZZUI_PATH",
    sibling_fallback=DESKTOP.parents[2] / "dazzui",
)

NATIVEAPI_SPEC = DependencySpec(
    name="nativeapi",
    rel_dest="libnativeapi/nativeapi",
    url="https://github.com/libnativeapi/nativeapi.git",
    revision=NATIVEAPI_REVISION,
    env_override="NATIVEAPI_SWIFT_PATH",
    sibling_fallback=DESKTOP.parents[3] / "libnativeapi" / "nativeapi",
    submodule="core",
)

CROSS_SWIFTUI_SPEC = DependencySpec(
    name="crossswift",
    rel_dest="libnativeapi/crossswift",
    url="https://github.com/libnativeapi/crossswift.git",
    revision=CROSS_SWIFTUI_REVISION,
    env_override="CROSS_SWIFTUI_PATH",
    sibling_fallback=DESKTOP.parents[3] / "libnativeapi" / "crossswift",
)


def run(*args: str | Path, cwd: Path = DESKTOP, env: dict[str, str] | None = None) -> None:
    subprocess.run([str(arg) for arg in args], cwd=cwd, check=True, env=env)


def ensure_link(link_path: Path, target_path: Path) -> Path:
    link_path.parent.mkdir(parents=True, exist_ok=True)
    resolved_target = target_path.resolve()
    if link_path.is_symlink() or link_path.exists():
        try:
            if link_path.resolve() == resolved_target:
                return link_path
        except OSError:
            pass
        if link_path.is_symlink() or link_path.is_file():
            link_path.unlink()
        else:
            shutil.rmtree(link_path)

    if os.name == "nt":
        run("cmd", "/c", "mklink", "/J", link_path, resolved_target)
    else:
        link_path.symlink_to(resolved_target, target_is_directory=True)
    return link_path


def ensure_dependency(spec: DependencySpec) -> Path:
    dest = DEPS / spec.rel_dest

    if external := os.environ.get(spec.env_override):
        target = Path(external).expanduser().resolve()
        if spec.name == "nativeapi" and target.name == "swift":
            target = target.parents[1]
        if not target.exists():
            raise FileNotFoundError(f"{spec.env_override} points to missing path: {target}")
        return ensure_link(dest, target)

    if (spec.sibling_fallback / ".git").exists():
        return ensure_link(dest, spec.sibling_fallback)

    if dest.is_symlink():
        dest.unlink()

    if not (dest / ".git").is_dir():
        dest.mkdir(parents=True, exist_ok=True)
        run("git", "init", dest)
        run("git", "-C", dest, "remote", "add", "origin", spec.url)
    else:
        run("git", "-C", dest, "remote", "set-url", "origin", spec.url)

    current = subprocess.run(
        ["git", "-C", str(dest), "rev-parse", "--verify", "HEAD"],
        text=True,
        capture_output=True,
    )
    if current.stdout.strip() != spec.revision:
        run("git", "-C", dest, "fetch", "--depth", "1", "origin", spec.revision)
        run("git", "-C", dest, "checkout", "--force", "--detach", spec.revision)

    if spec.submodule and (dest / ".gitmodules").is_file():
        run("git", "-C", dest, "submodule", "update", "--init", "--recursive", spec.submodule)

    return dest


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

    if args.crossswift_only:
        ensure_dependency(CROSS_SWIFTUI_SPEC)
        return

    ensure_dependency(NATIVEAPI_SPEC)
    ensure_dependency(DAZZUI_SPEC)
    if not args.skip_crossswift:
        ensure_dependency(CROSS_SWIFTUI_SPEC)


if __name__ == "__main__":
    main()
