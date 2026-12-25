#!/usr/bin/env python3
"""Generate pure-SwiftUI Phosphor Icons vector catalog for DazzDrop Mobile.

Reads official Phosphor SVG path definitions from @phosphor-icons/react (MIT License)
and converts them into zero-dependency SwiftUI Shape vector command tables:
  - apps/mobile/DazzDrop/Shared/Views/MobileIcon.swift

Usage:
    python3 scripts/generate_phosphor_icons.py --defs-dir /path/to/@phosphor-icons/react/dist/defs
"""

from __future__ import annotations

import argparse
import math
import os
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]

# MobileSymbol entries: (enum_case, phosphor_name, weight)
MOBILE_ICONS: list[tuple[str, str, str]] = [
    # Primary navigation
    ("tabReceive", "DownloadSimple", "regular"),
    ("tabReceiveFilled", "DownloadSimple", "bold"),
    ("tabSend", "UploadSimple", "regular"),
    ("tabSendFilled", "UploadSimple", "bold"),
    # Top chrome & general controls
    ("settings", "GearSix", "regular"),
    ("settingsFilled", "GearSix", "fill"),
    ("help", "Question", "regular"),
    ("qrCode", "QrCode", "regular"),
    ("scan", "Scan", "regular"),
    ("paperclip", "Paperclip", "regular"),
    # Content & media types
    ("folder", "Folder", "fill"),
    ("photo", "Image", "fill"),
    ("video", "VideoCamera", "fill"),
    ("document", "FileText", "fill"),
    ("archive", "FileZip", "fill"),
    ("textSnippet", "TextAlignLeft", "regular"),
    ("link", "Link", "regular"),
    ("clipboard", "ClipboardText", "regular"),
    # Device form factors
    ("laptop", "Laptop", "regular"),
    ("phone", "DeviceMobile", "regular"),
    ("tablet", "DeviceTablet", "regular"),
    ("desktop", "Desktop", "regular"),
    ("globe", "Globe", "regular"),
    # Transport & protocols
    ("wifi", "WifiHigh", "regular"),
    ("proximity", "Broadcast", "regular"),
    ("relay", "CloudCheck", "regular"),
    ("interopDevices", "Devices", "regular"),
    # Trust & security
    ("shieldCheck", "ShieldCheck", "fill"),
    ("shieldWarning", "ShieldWarning", "fill"),
    ("shieldSlash", "ShieldSlash", "regular"),
    ("handBlock", "Prohibit", "regular"),
    ("lock", "LockSimple", "fill"),
    ("key", "Key", "fill"),
    # Visibility & people
    ("people", "Users", "fill"),
    ("personCheck", "UserCheck", "fill"),
    ("eye", "Eye", "fill"),
    ("eyeOff", "EyeSlash", "fill"),
    ("clock", "Clock", "fill"),
    # Status & actions
    ("checkmark", "Check", "bold"),
    ("checkmarkCircleFilled", "CheckCircle", "fill"),
    ("circle", "Circle", "regular"),
    ("dismiss", "X", "bold"),
    ("chevronRight", "CaretRight", "regular"),
    ("chevronDown", "CaretDown", "regular"),
    ("add", "Plus", "bold"),
    ("delete", "Trash", "regular"),
    ("copy", "Copy", "regular"),
    ("share", "Export", "regular"),
    ("refresh", "ArrowsClockwise", "regular"),
    ("reset", "ArrowCounterClockwise", "regular"),
    ("colorFilled", "Palette", "fill"),
    ("storageFilled", "HardDrives", "fill"),
    ("infoFilled", "Info", "fill"),
    ("externalLink", "ArrowSquareOut", "regular"),
    ("warningFilled", "Warning", "fill"),
    ("arrowDownCircle", "ArrowCircleDown", "fill"),
    ("arrowUpCircle", "ArrowCircleUp", "fill"),
    ("sparkle", "Sparkle", "regular"),
    ("wrench", "Wrench", "fill"),
]


def find_phosphor_defs_dir(explicit: str | None) -> Path:
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if path.is_dir():
            return path
        raise FileNotFoundError(f"Phosphor defs directory not found: {path}")

    env_dir = os.environ.get("PHOSPHOR_DEFS_DIR")
    if env_dir:
        path = Path(env_dir).expanduser().resolve()
        if path.is_dir():
            return path

    direct = ROOT / "node_modules/@phosphor-icons/react/dist/defs"
    if direct.is_dir():
        return direct

    pnpm_candidates = sorted(
        (ROOT / "node_modules/.pnpm").glob(
            "@phosphor-icons+react*/node_modules/@phosphor-icons/react/dist/defs"
        )
    )
    if pnpm_candidates:
        return pnpm_candidates[0]

    raise FileNotFoundError(
        "Could not locate @phosphor-icons/react/dist/defs. "
        "Pass --defs-dir or set PHOSPHOR_DEFS_DIR."
    )


def extract_phosphor_paths(defs_dir: Path, icon_name: str, weight: str) -> list[str]:
    file_path = defs_dir / f"{icon_name}.es.js"
    if not file_path.is_file():
        raise FileNotFoundError(f"Phosphor definition not found: {file_path}")
    text = file_path.read_text(encoding="utf-8")
    marker = f'"{weight}",'
    start = text.find(marker)
    if start < 0:
        raise ValueError(f"Weight '{weight}' not found in {file_path}")
    rest = text[start + len(marker) :]
    end_match = re.search(r"\n  \],\n  \[|\n  \]\n\]\)", rest)
    block = rest[: end_match.start()] if end_match else rest
    paths = re.findall(r'd:\s*"([^"]+)"', block)
    if not paths:
        raise ValueError(f"No path data found for {icon_name} ({weight}) in {file_path}")
    return paths


TOKEN_RE = re.compile(
    r"([MmZzLlHhVvCcSsQqTtAa])|([-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?)"
)


def arc_to_cubics(
    x1: float,
    y1: float,
    rx: float,
    ry: float,
    phi_deg: float,
    large_arc: int,
    sweep: int,
    x2: float,
    y2: float,
) -> list[tuple[float, float, float, float, float, float]]:
    """Convert an SVG elliptical arc (F.6.5/F.6.6) to cubic Bezier segments."""
    if x1 == x2 and y1 == y2:
        return []
    rx = abs(rx)
    ry = abs(ry)
    if rx == 0 or ry == 0:
        return [(x1, y1, x2, y2, x2, y2)]

    phi = math.radians(phi_deg % 360.0)
    cos_phi = math.cos(phi)
    sin_phi = math.sin(phi)

    dx2 = (x1 - x2) / 2.0
    dy2 = (y1 - y2) / 2.0
    x1p = cos_phi * dx2 + sin_phi * dy2
    y1p = -sin_phi * dx2 + cos_phi * dy2

    lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry)
    if lam > 1.0:
        scale = math.sqrt(lam)
        rx *= scale
        ry *= scale

    rx2 = rx * rx
    ry2 = ry * ry
    x1p2 = x1p * x1p
    y1p2 = y1p * y1p

    num = max(0.0, rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2)
    den = rx2 * y1p2 + ry2 * x1p2
    factor = math.sqrt(num / den) if den > 0 else 0.0
    if large_arc == sweep:
        factor = -factor

    cxp = factor * (rx * y1p) / ry
    cyp = factor * -(ry * x1p) / rx

    cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) / 2.0
    cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) / 2.0

    def vec_angle(ux: float, uy: float, vx: float, vy: float) -> float:
        dot = ux * vx + uy * vy
        mag = math.hypot(ux, uy) * math.hypot(vx, vy)
        cos_a = max(-1.0, min(1.0, dot / mag)) if mag > 0 else 1.0
        ang = math.acos(cos_a)
        if ux * vy - uy * vx < 0:
            ang = -ang
        return ang

    ux = (x1p - cxp) / rx
    uy = (y1p - cyp) / ry
    vx = (-x1p - cxp) / rx
    vy = (-y1p - cyp) / ry

    theta1 = vec_angle(1.0, 0.0, ux, uy)
    dtheta = vec_angle(ux, uy, vx, vy)
    if not sweep and dtheta > 0:
        dtheta -= 2.0 * math.pi
    elif sweep and dtheta < 0:
        dtheta += 2.0 * math.pi

    segments = max(1, int(math.ceil(abs(dtheta) / (math.pi / 2.0))))
    delta = dtheta / segments
    alpha = (4.0 / 3.0) * math.tan(delta / 4.0)

    def map_pt(px: float, py: float) -> tuple[float, float]:
        return (
            cos_phi * (rx * px) - sin_phi * (ry * py) + cx,
            sin_phi * (rx * px) + cos_phi * (ry * py) + cy,
        )

    cubics: list[tuple[float, float, float, float, float, float]] = []
    t = theta1
    for _ in range(segments):
        t2 = t + delta
        cos_t, sin_t = math.cos(t), math.sin(t)
        cos_t2, sin_t2 = math.cos(t2), math.sin(t2)
        c1 = map_pt(cos_t - alpha * sin_t, sin_t + alpha * cos_t)
        c2 = map_pt(cos_t2 + alpha * sin_t2, sin_t2 - alpha * cos_t2)
        ep = map_pt(cos_t2, sin_t2)
        cubics.append((c1[0], c1[1], c2[0], c2[1], ep[0], ep[1]))
        t = t2
    return cubics


def parse_svg_path(d: str) -> list[tuple]:
    """Parse an SVG path string into normalized move/line/curve/close commands."""
    tokens = TOKEN_RE.findall(d)
    idx = 0
    n = len(tokens)
    commands: list[tuple] = []

    cx = cy = 0.0
    sx = sy = 0.0
    last_ctrl: tuple[float, float] | None = None
    last_cmd = ""

    def next_num() -> float:
        nonlocal idx
        cmd, num = tokens[idx]
        if cmd:
            raise ValueError(f"Expected number, got command {cmd} in: {d}")
        idx += 1
        return float(num)

    def next_flag() -> int:
        nonlocal idx
        cmd, num = tokens[idx]
        if cmd:
            raise ValueError(f"Expected arc flag, got command {cmd} in: {d}")
        idx += 1
        return int(float(num))

    def has_num() -> bool:
        return idx < n and tokens[idx][0] == ""

    while idx < n:
        cmd, _ = tokens[idx]
        if cmd:
            idx += 1
        else:
            cmd = last_cmd

        if cmd in ("M", "m"):
            first = True
            while has_num():
                x, y = next_num(), next_num()
                if cmd == "m":
                    x += cx
                    y += cy
                if first:
                    commands.append(("move", x, y))
                    sx, sy = x, y
                    first = False
                else:
                    commands.append(("line", x, y))
                cx, cy = x, y
            last_ctrl = None
            last_cmd = "L" if cmd == "M" else "l"
        elif cmd in ("L", "l"):
            while has_num():
                x, y = next_num(), next_num()
                if cmd == "l":
                    x += cx
                    y += cy
                commands.append(("line", x, y))
                cx, cy = x, y
            last_ctrl = None
            last_cmd = cmd
        elif cmd in ("H", "h"):
            while has_num():
                x = next_num()
                if cmd == "h":
                    x += cx
                commands.append(("line", x, cy))
                cx = x
            last_ctrl = None
            last_cmd = cmd
        elif cmd in ("V", "v"):
            while has_num():
                y = next_num()
                if cmd == "v":
                    y += cy
                commands.append(("line", cx, y))
                cy = y
            last_ctrl = None
            last_cmd = cmd
        elif cmd in ("C", "c"):
            while has_num():
                x1, y1 = next_num(), next_num()
                x2, y2 = next_num(), next_num()
                x, y = next_num(), next_num()
                if cmd == "c":
                    x1 += cx
                    y1 += cy
                    x2 += cx
                    y2 += cy
                    x += cx
                    y += cy
                commands.append(("curve", x1, y1, x2, y2, x, y))
                last_ctrl = (x2, y2)
                cx, cy = x, y
            last_cmd = cmd
        elif cmd in ("S", "s"):
            while has_num():
                if last_cmd in ("C", "c", "S", "s") and last_ctrl is not None:
                    x1 = 2 * cx - last_ctrl[0]
                    y1 = 2 * cy - last_ctrl[1]
                else:
                    x1, y1 = cx, cy
                x2, y2 = next_num(), next_num()
                x, y = next_num(), next_num()
                if cmd == "s":
                    x2 += cx
                    y2 += cy
                    x += cx
                    y += cy
                commands.append(("curve", x1, y1, x2, y2, x, y))
                last_ctrl = (x2, y2)
                cx, cy = x, y
                last_cmd = cmd
        elif cmd in ("Q", "q"):
            while has_num():
                qx, qy = next_num(), next_num()
                x, y = next_num(), next_num()
                if cmd == "q":
                    qx += cx
                    qy += cy
                    x += cx
                    y += cy
                c1x = cx + (2.0 / 3.0) * (qx - cx)
                c1y = cy + (2.0 / 3.0) * (qy - cy)
                c2x = x + (2.0 / 3.0) * (qx - x)
                c2y = y + (2.0 / 3.0) * (qy - y)
                commands.append(("curve", c1x, c1y, c2x, c2y, x, y))
                last_ctrl = (qx, qy)
                cx, cy = x, y
            last_cmd = cmd
        elif cmd in ("T", "t"):
            while has_num():
                if last_cmd in ("Q", "q", "T", "t") and last_ctrl is not None:
                    qx = 2 * cx - last_ctrl[0]
                    qy = 2 * cy - last_ctrl[1]
                else:
                    qx, qy = cx, cy
                x, y = next_num(), next_num()
                if cmd == "t":
                    x += cx
                    y += cy
                c1x = cx + (2.0 / 3.0) * (qx - cx)
                c1y = cy + (2.0 / 3.0) * (qy - cy)
                c2x = x + (2.0 / 3.0) * (qx - x)
                c2y = y + (2.0 / 3.0) * (qy - y)
                commands.append(("curve", c1x, c1y, c2x, c2y, x, y))
                last_ctrl = (qx, qy)
                cx, cy = x, y
                last_cmd = cmd
        elif cmd in ("A", "a"):
            while has_num():
                rx, ry = next_num(), next_num()
                rot = next_num()
                large = next_flag()
                sweep = next_flag()
                x, y = next_num(), next_num()
                if cmd == "a":
                    x += cx
                    y += cy
                for c1x, c1y, c2x, c2y, ex, ey in arc_to_cubics(
                    cx, cy, rx, ry, rot, large, sweep, x, y
                ):
                    commands.append(("curve", c1x, c1y, c2x, c2y, ex, ey))
                cx, cy = x, y
            last_ctrl = None
            last_cmd = cmd
        elif cmd in ("Z", "z"):
            commands.append(("close",))
            cx, cy = sx, sy
            last_ctrl = None
            last_cmd = cmd
        else:
            raise ValueError(f"Unsupported SVG path command: {cmd}")
    return commands


def fmt_num(v: float) -> str:
    rounded = round(v, 3)
    if rounded == 0:
        rounded = 0.0
    if abs(rounded - round(rounded)) < 1e-6:
        return str(int(round(rounded)))
    return f"{rounded:.3f}".rstrip("0").rstrip(".")


def fmt_command(cmd: tuple) -> str:
    kind = cmd[0]
    if kind == "move":
        return f".move({fmt_num(cmd[1])}, {fmt_num(cmd[2])})"
    if kind == "line":
        return f".line({fmt_num(cmd[1])}, {fmt_num(cmd[2])})"
    if kind == "curve":
        nums = ", ".join(fmt_num(x) for x in cmd[1:])
        return f".curve({nums})"
    if kind == "close":
        return ".close"
    raise ValueError(f"Unknown command: {kind}")


def commands_for_icon(defs_dir: Path, icon_name: str, weight: str) -> list[tuple]:
    out: list[tuple] = []
    for d in extract_phosphor_paths(defs_dir, icon_name, weight):
        out.extend(parse_svg_path(d))
    return out


def generate_mobile_icons(defs_dir: Path) -> str:
    unique_keys: dict[tuple[str, str], str] = {}
    for _, pname, weight in MOBILE_ICONS:
        key = (pname, weight)
        if key not in unique_keys:
            var = pname[0].lower() + pname[1:] + ("" if weight == "regular" else weight.capitalize())
            unique_keys[key] = var

    lines: list[str] = [
        "// Generated by scripts/generate_phosphor_icons.py from @phosphor-icons/react (MIT License).",
        "// Do not edit by hand; update scripts/generate_phosphor_icons.py and re-run it.",
        "",
        "import SwiftUI",
        "",
        "#if os(iOS) && canImport(UIKit)",
        "  import UIKit",
        "#endif",
        "",
        "/// Semantic icon catalog for DazzDrop Mobile backed by pure-SwiftUI",
        "/// Phosphor Icons vector geometry (MIT License) with zero external dependencies.",
        "public enum MobileSymbol: String, Codable, Sendable, Hashable, CaseIterable {",
    ]

    for case_name, _, _ in MOBILE_ICONS:
        lines.append(f"  case {case_name}")

    lines.extend(
        [
            "",
            "  internal var vectorCommands: [MobileVectorCommand] {",
            "    switch self {",
        ]
    )
    for case_name, pname, weight in MOBILE_ICONS:
        var = unique_keys[(pname, weight)]
        lines.append(f"    case .{case_name}: MobilePhosphorPaths.{var}")

    lines.extend(
        [
            "    }",
            "  }",
            "",
            "  /// Template `Image` suited for UIKit-bridged containers (`Tab`,",
            "  /// `ToolbarItem`, `swipeActions`, `Menu`) that read intrinsic asset size.",
            "  public var image: Image {",
            "    #if os(iOS) && canImport(UIKit)",
            "      return Image(uiImage: MobilePhosphorImageCache.templateImage(for: self, pointSize: 22))",
            "    #else",
            '      return Image(systemName: "circle")',
            "    #endif",
            "  }",
            "}",
            "",
            "/// Pure-SwiftUI Phosphor icon scaled to an explicit square frame.",
            "public struct MobileIcon: View {",
            "  public let symbol: MobileSymbol",
            "  public let size: CGFloat",
            "",
            "  public init(_ symbol: MobileSymbol, size: CGFloat = 16) {",
            "    self.symbol = symbol",
            "    self.size = size",
            "  }",
            "",
            "  public var body: some View {",
            "    MobileVectorShape(commands: symbol.vectorCommands)",
            "      .frame(width: size, height: size)",
            "      .accessibilityHidden(true)",
            "  }",
            "}",
            "",
            "internal enum MobileVectorCommand: Sendable {",
            "  case move(CGFloat, CGFloat)",
            "  case line(CGFloat, CGFloat)",
            "  case curve(CGFloat, CGFloat, CGFloat, CGFloat, CGFloat, CGFloat)",
            "  case close",
            "}",
            "",
            "private struct MobileVectorShape: Shape {",
            "  let commands: [MobileVectorCommand]",
            "",
            "  func path(in rect: CGRect) -> Path {",
            "    var path = Path()",
            "    guard rect.width > 0, rect.height > 0 else { return path }",
            "    let scale = min(rect.width, rect.height) / 256.0",
            "    let ox = rect.minX + (rect.width - 256.0 * scale) / 2.0",
            "    let oy = rect.minY + (rect.height - 256.0 * scale) / 2.0",
            "    @inline(__always) func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint {",
            "      CGPoint(x: ox + x * scale, y: oy + y * scale)",
            "    }",
            "    for cmd in commands {",
            "      switch cmd {",
            "      case .move(let x, let y): path.move(to: pt(x, y))",
            "      case .line(let x, let y): path.addLine(to: pt(x, y))",
            "      case .curve(let c1x, let c1y, let c2x, let c2y, let x, let y):",
            "        path.addCurve(to: pt(x, y), control1: pt(c1x, c1y), control2: pt(c2x, c2y))",
            "      case .close: path.closeSubpath()",
            "      }",
            "    }",
            "    return path",
            "  }",
            "}",
            "",
            "#if os(iOS) && canImport(UIKit)",
            "  private enum MobilePhosphorImageCache {",
            "    private static let lock = NSLock()",
            "    private static var cache: [String: UIImage] = [:]",
            "",
            "    static func templateImage(for symbol: MobileSymbol, pointSize: CGFloat) -> UIImage {",
            '      let key = "\\(symbol.rawValue)@\\(Int(pointSize))"',
            "      lock.lock()",
            "      if let existing = cache[key] {",
            "        lock.unlock()",
            "        return existing",
            "      }",
            "      lock.unlock()",
            "",
            "      let format = UIGraphicsImageRendererFormat()",
            "      format.opaque = false",
            "      let renderer = UIGraphicsImageRenderer(",
            "        size: CGSize(width: pointSize, height: pointSize), format: format)",
            "      let rendered = renderer.image { ctx in",
            "        let scale = pointSize / 256.0",
            "        let cgPath = CGMutablePath()",
            "        for cmd in symbol.vectorCommands {",
            "          switch cmd {",
            "          case .move(let x, let y):",
            "            cgPath.move(to: CGPoint(x: x * scale, y: y * scale))",
            "          case .line(let x, let y):",
            "            cgPath.addLine(to: CGPoint(x: x * scale, y: y * scale))",
            "          case .curve(let c1x, let c1y, let c2x, let c2y, let x, let y):",
            "            cgPath.addCurve(",
            "              to: CGPoint(x: x * scale, y: y * scale),",
            "              control1: CGPoint(x: c1x * scale, y: c1y * scale),",
            "              control2: CGPoint(x: c2x * scale, y: c2y * scale))",
            "          case .close:",
            "            cgPath.closeSubpath()",
            "          }",
            "        }",
            "        ctx.cgContext.setFillColor(UIColor.label.cgColor)",
            "        ctx.cgContext.addPath(cgPath)",
            "        ctx.cgContext.fillPath()",
            "      }.withRenderingMode(.alwaysTemplate)",
            "",
            "      lock.lock()",
            "      cache[key] = rendered",
            "      lock.unlock()",
            "      return rendered",
            "    }",
            "  }",
            "#endif",
            "",
            "private enum MobilePhosphorPaths {",
        ]
    )

    for (pname, weight), var in sorted(unique_keys.items(), key=lambda item: item[1]):
        cmds = commands_for_icon(defs_dir, pname, weight)
        lines.append(f"  static let {var}: [MobileVectorCommand] = [")
        for cmd in cmds:
            lines.append(f"    {fmt_command(cmd)},")
        lines.append("  ]")

    lines.append("}")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--defs-dir",
        help="Path to @phosphor-icons/react/dist/defs directory",
    )
    args = parser.parse_args()
    defs_dir = find_phosphor_defs_dir(args.defs_dir)
    target = ROOT / "apps/mobile/DazzDrop/Shared/Views/MobileIcon.swift"
    content = generate_mobile_icons(defs_dir)
    target.write_text(content, encoding="utf-8")
    print(f"Wrote {target.relative_to(ROOT)} ({len(content.splitlines())} lines)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
