#!/usr/bin/env python3
"""Check DazzDrop i18n `.strings` catalogs for missing keys, syntax issues, and placeholder parity.

Validates:
  - Desktop Apple `.strings` catalogs (`apps/desktop/DazzDrop/Resources/*.lproj/*.strings`)
  - Mobile Apple `.strings` catalogs (`apps/mobile/DazzDrop/*.lproj/*.strings`)

Run from anywhere:
    python3 scripts/check_i18n.py
    python3 scripts/check_i18n.py desktop mobile
    python3 scripts/check_i18n.py --summary
    python3 scripts/check_i18n.py --json
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import sys
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]

APP_DISPLAY_LANGUAGES: tuple[str, ...] = (
    "en",
    "es",
    "fr",
    "ja",
    "ko",
    "zh-Hans",
    "zh-Hant",
)

STRINGS_TARGETS: dict[str, tuple[Path, tuple[str, ...]]] = {
    "desktop": (
        REPO_ROOT / "apps/desktop/DazzDrop/Resources",
        APP_DISPLAY_LANGUAGES,
    ),
    "mobile": (
        REPO_ROOT / "apps/mobile/DazzDrop",
        APP_DISPLAY_LANGUAGES,
    ),
}

REQUIRED_CATALOGS: tuple[str, ...] = ("Localizable.strings", "InfoPlist.strings")


@dataclass
class CatalogReport:
    target: str
    catalog: str
    locales: list[str]
    total_keys: int = 0
    missing_by_key: dict[str, list[str]] = field(default_factory=dict)
    missing_by_locale: dict[str, list[str]] = field(default_factory=dict)
    structural_errors: list[str] = field(default_factory=list)

    @property
    def ok(self) -> bool:
        return not self.missing_by_key and not self.structural_errors

    @property
    def issue_count(self) -> int:
        return len(self.structural_errors) + sum(
            len(keys) for keys in self.missing_by_locale.values()
        )


def rel(path: Path) -> str:
    try:
        return path.relative_to(REPO_ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def parse_strings_strict(
    text: str,
    source_label: str,
) -> tuple[dict[str, str], list[str]]:
    """Parse an Apple `.strings` file, reporting syntax errors and duplicate keys."""
    entries: dict[str, str] = {}
    first_seen_line: dict[str, int] = {}
    errors: list[str] = []

    idx = 0
    length = len(text)
    line = 1

    if text.startswith("\ufeff"):
        idx = 1

    def skip_ws_and_comments() -> bool:
        nonlocal idx, line
        while idx < length:
            ch = text[idx]
            if ch in (" ", "\t", "\r"):
                idx += 1
                continue
            if ch == "\n":
                idx += 1
                line += 1
                continue
            if ch == "/" and idx + 1 < length and text[idx + 1] == "/":
                idx += 2
                while idx < length and text[idx] != "\n":
                    idx += 1
                continue
            if ch == "/" and idx + 1 < length and text[idx + 1] == "*":
                start_line = line
                idx += 2
                closed = False
                while idx + 1 < length:
                    if text[idx] == "\n":
                        line += 1
                        idx += 1
                    elif text[idx] == "*" and text[idx + 1] == "/":
                        idx += 2
                        closed = True
                        break
                    else:
                        idx += 1
                if not closed:
                    errors.append(
                        f"{source_label}:{start_line} unterminated block comment"
                    )
                    idx = length
                    return False
                continue
            break
        return True

    def read_quoted() -> tuple[str | None, int]:
        nonlocal idx, line
        start_line = line
        if idx >= length or text[idx] != '"':
            return None, start_line
        idx += 1
        out: list[str] = []
        while idx < length:
            ch = text[idx]
            idx += 1
            if ch == '"':
                return "".join(out), start_line
            if ch == "\n":
                line += 1
                out.append(ch)
                continue
            if ch == "\\":
                if idx >= length:
                    errors.append(
                        f"{source_label}:{start_line} unterminated escape sequence"
                    )
                    return None, start_line
                nxt = text[idx]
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
                elif nxt == "\n":
                    line += 1
                else:
                    out.append(nxt)
            else:
                out.append(ch)
        errors.append(f"{source_label}:{start_line} unterminated string literal")
        return None, start_line

    def recover_to_next_line() -> None:
        nonlocal idx, line
        while idx < length and text[idx] != "\n":
            idx += 1
        if idx < length and text[idx] == "\n":
            idx += 1
            line += 1

    while idx < length:
        if not skip_ws_and_comments() or idx >= length:
            break

        if text[idx] != '"':
            errors.append(
                f"{source_label}:{line} expected quoted key, found `{text[idx]}`"
            )
            recover_to_next_line()
            continue

        key, key_line = read_quoted()
        if key is None:
            recover_to_next_line()
            continue

        if not skip_ws_and_comments() or idx >= length or text[idx] != "=":
            errors.append(f"{source_label}:{key_line} expected `=` after key `{key}`")
            recover_to_next_line()
            continue
        idx += 1

        if not skip_ws_and_comments() or idx >= length or text[idx] != '"':
            errors.append(
                f"{source_label}:{key_line} expected quoted value for key `{key}`"
            )
            recover_to_next_line()
            continue

        value, _ = read_quoted()
        if value is None:
            recover_to_next_line()
            continue

        if not skip_ws_and_comments() or idx >= length or text[idx] != ";":
            errors.append(
                f"{source_label}:{key_line} expected `;` after value for key `{key}`"
            )
            recover_to_next_line()
            continue
        idx += 1

        if key in entries:
            errors.append(
                f"{source_label}:{key_line} duplicate key `{key}` (first seen at line {first_seen_line[key]})"
            )
        else:
            entries[key] = value
            first_seen_line[key] = key_line

    return entries, errors


def check_strings_target(target_name: str, root: Path, locales: tuple[str, ...]) -> list[CatalogReport]:
    reports: list[CatalogReport] = []
    for catalog in REQUIRED_CATALOGS:
        report = CatalogReport(
            target=target_name,
            catalog=catalog,
            locales=list(locales),
        )
        per_locale: dict[str, dict[str, str]] = {}
        all_keys: set[str] = set()

        for locale in locales:
            path = root / f"{locale}.lproj" / catalog
            if not path.is_file():
                report.structural_errors.append(f"missing catalog `{rel(path)}`")
                per_locale[locale] = {}
                continue
            entries, parse_errors = parse_strings_strict(
                path.read_text(encoding="utf-8"),
                rel(path),
            )
            report.structural_errors.extend(parse_errors)
            per_locale[locale] = entries
            all_keys.update(entries.keys())

        report.total_keys = len(all_keys)
        en_entries = per_locale.get("en", {})

        if catalog == "Localizable.strings":
            sorted_keys = sorted(all_keys)
            key_set = set(sorted_keys)
            for key in sorted_keys:
                parts = key.split(".")
                for i in range(1, len(parts)):
                    prefix = ".".join(parts[:i])
                    if prefix in key_set:
                        report.structural_errors.append(
                            f"{target_name}/{catalog} key `{prefix}` collides with child key `{key}` (cannot be both leaf and namespace)"
                        )

        for key in sorted(all_keys):
            missing_locales = [loc for loc in locales if key not in per_locale.get(loc, {})]
            if missing_locales:
                report.missing_by_key[key] = missing_locales
                for loc in missing_locales:
                    report.missing_by_locale.setdefault(loc, []).append(key)

            # Verify `{}` placeholder parity against English source catalog
            if key in en_entries:
                expected_placeholders = en_entries[key].count("{}")
                for loc in locales:
                    if loc == "en" or key not in per_locale.get(loc, {}):
                        continue
                    actual_placeholders = per_locale[loc][key].count("{}")
                    if actual_placeholders != expected_placeholders:
                        report.structural_errors.append(
                            f"{target_name}/{loc}.lproj/{catalog} key `{key}` has {actual_placeholders} `{{}}` placeholder(s), expected {expected_placeholders}"
                        )

        reports.append(report)
    return reports


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "targets",
        nargs="*",
        choices=tuple(STRINGS_TARGETS.keys()),
        help="Optional subset of targets to check (default: all)",
    )
    parser.add_argument("--summary", action="store_true", help="Show summary only")
    parser.add_argument("--json", action="store_true", help="Emit JSON output")
    args = parser.parse_args()

    selected = args.targets or list(STRINGS_TARGETS.keys())
    reports: list[CatalogReport] = []
    for target in selected:
        root, locales = STRINGS_TARGETS[target]
        reports.extend(check_strings_target(target, root, locales))

    failed = any(not r.ok for r in reports)

    if args.json:
        payload: list[dict[str, Any]] = [
            {
                "target": r.target,
                "catalog": r.catalog,
                "locales": r.locales,
                "total_keys": r.total_keys,
                "ok": r.ok,
                "missing_by_locale": r.missing_by_locale,
                "structural_errors": r.structural_errors,
            }
            for r in reports
        ]
        print(json.dumps(payload, indent=2, ensure_ascii=False))
        return 1 if failed else 0

    for report in reports:
        status = "PASS" if report.ok else f"FAIL ({report.issue_count})"
        print(
            f"  [{status}] {report.target}/{report.catalog} "
            f"({report.total_keys} keys × {len(report.locales)} locales)"
        )
        if not args.summary and not report.ok:
            for err in report.structural_errors:
                print(f"    - [error] {err}", file=sys.stderr)
            for loc, keys in sorted(report.missing_by_locale.items()):
                preview = ", ".join(keys[:10])
                more = f" (+{len(keys) - 10} more)" if len(keys) > 10 else ""
                print(f"    - [missing:{loc}] {preview}{more}", file=sys.stderr)

    if failed:
        print("\ni18n check failed.", file=sys.stderr)
        return 1

    print("\nAll i18n checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
