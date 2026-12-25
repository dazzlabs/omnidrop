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


def escape_strings(value: str) -> str:
    """Escape a string value for Apple `.strings` files."""
    return (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\r", "\\r")
        .replace("\t", "\\t")
    )


def _read_quoted_strings_token(line: str, start: int) -> tuple[str, int] | None:
    """Read a double-quoted token from an Apple `.strings` line starting after the opening quote."""
    out: list[str] = []
    idx = start
    length = len(line)
    while idx < length:
        ch = line[idx]
        idx += 1
        if ch == '"':
            return "".join(out), idx
        if ch == "\\" and idx < length:
            nxt = line[idx]
            idx += 1
            if nxt == "n":
                out.append("\n")
            elif nxt == "r":
                out.append("\r")
            elif nxt == "t":
                out.append("\t")
            elif nxt == '"':
                out.append('"')
            elif nxt == "\\":
                out.append("\\")
            else:
                out.append(nxt)
        else:
            out.append(ch)
    return None


def parse_strings_file(text: str) -> dict[str, str]:
    """Parse an Apple `.strings` file (`"key" = "value";`) into a `key -> value` dict."""
    result: dict[str, str] = {}
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line.startswith('"'):
            continue
        parsed_key = _read_quoted_strings_token(line, 1)
        if parsed_key is None:
            continue
        key, idx = parsed_key
        quote_pos = line.find('"', idx)
        if quote_pos == -1:
            continue
        parsed_value = _read_quoted_strings_token(line, quote_pos + 1)
        if parsed_value is None:
            continue
        value, _ = parsed_value
        result[key] = value
    return result


def render_strings_file(messages: dict[str, str]) -> str:
    """Render `key -> value` pairs as a sorted Apple `.strings` file."""
    lines = [
        f'"{escape_strings(key)}" = "{escape_strings(messages[key])}";'
        for key in sorted(messages)
    ]
    lines.append("")
    return "\n".join(lines)
