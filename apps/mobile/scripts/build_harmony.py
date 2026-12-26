#!/usr/bin/env python3
"""Build DazzDrop.hap for HarmonyOS with live Rust dazzdrop_runtime via CrossSwift."""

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
FFI_INCLUDE_DIR = (
    ROOT / "packages/runtime/swift/dazzdrop_runtime/Sources/dazzdrop_runtimeFFI/include"
)
FFI_HEADER = FFI_INCLUDE_DIR / "dazzdrop_runtimeFFI.h"
XCODEPROJ = MOBILE / "DazzDrop.xcodeproj"
DEFAULT_DERIVED_DATA = MOBILE / ".build/harmony"
APP_NAME = "DazzDrop"
RUST_TARGET = "aarch64-unknown-linux-ohos"
ABI = "arm64-v8a"
OHOS_PERMISSIONS = [
    {"name": "ohos.permission.INTERNET"},
    {"name": "ohos.permission.GET_NETWORK_INFO"},
    {"name": "ohos.permission.GET_WIFI_INFO"},
]


def ensure_tool_paths(env: dict[str, str]) -> None:
    extras = [
        str(Path.home() / ".cargo/bin"),
        str(Path.home() / ".local/bin"),
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    current = [entry for entry in env.get("PATH", "").split(os.pathsep) if entry]
    prefix = [entry for entry in extras if entry not in current]
    if prefix:
        env["PATH"] = os.pathsep.join(prefix + current)


def run(
    *args: str | Path,
    cwd: Path = ROOT,
    env: dict[str, str] | None = None,
    capture: bool = False,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(arg) for arg in args],
        cwd=cwd,
        env=env,
        check=check,
        text=True,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.STDOUT if capture else None,
    )


def resolve_crossswift_root(explicit: str | None, env: dict[str, str]) -> Path:
    candidates = [
        explicit,
        env.get("CROSS_SWIFTUI_PATH"),
        str(ROOT / "apps/desktop/.deps/libnativeapi/crossswift"),
        str(ROOT.parents[1] / "libnativeapi/crossswift"),
    ]
    for raw in candidates:
        if raw and Path(raw).is_dir():
            return Path(raw).resolve()
    raise FileNotFoundError(
        "CrossSwift checkout not found. Pass --crossswift-path or run `python3 apps/desktop/scripts/bootstrap.py --crossswift-only`."
    )


def resolve_crossxcodebuild(crossswift_root: Path) -> Path:
    candidates = [
        crossswift_root / ".build/release/crossxcodebuild",
        crossswift_root / ".build/debug/crossxcodebuild",
        Path(shutil.which("crossxcodebuild") or ""),
        Path(shutil.which("CrossXcodeBuild") or ""),
    ]
    for candidate in candidates:
        if str(candidate) and candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate.resolve()
    raise FileNotFoundError("crossxcodebuild executable not found.")


def resolve_deveco_home(env: dict[str, str]) -> Path | None:
    candidates = [
        env.get("DEVECO_STUDIO_HOME"),
        "/Applications/DevEco-Studio.app/Contents",
    ]
    for raw in candidates:
        if raw and Path(raw).is_dir():
            return Path(raw).resolve()
    return None


def resolve_ohos_ndk(deveco_home: Path | None, env: dict[str, str]) -> Path:
    candidates: list[Path] = []
    for key in ("OHOS_NDK_HOME", "HARMONY_NDK_HOME"):
        if val := env.get(key):
            candidates.append(Path(val).expanduser())
    if deveco_home is not None:
        candidates.append(deveco_home / "sdk/default/openharmony/native")
    candidates.append(
        Path.home() / "development/ohos/command-line-tools/sdk/default/openharmony/native"
    )
    for candidate in candidates:
        if (candidate / "llvm/bin/clang").is_file() and (candidate / "sysroot").is_dir():
            return candidate.resolve()
    raise FileNotFoundError(
        "HarmonyOS native NDK not found. Install DevEco Studio or set OHOS_NDK_HOME."
    )


def cargo_target_dir(env: dict[str, str]) -> Path:
    res = run(
        "cargo",
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
        RUST_MANIFEST,
        env=env,
        capture=True,
    )
    return Path(json.loads(res.stdout)["target_directory"])


def build_rust_runtime(
    profile: str,
    ohos_ndk: Path,
    base_env: dict[str, str],
) -> Path:
    clang = ohos_ndk / "llvm/bin/clang"
    clangxx = ohos_ndk / "llvm/bin/clang++"
    llvm_ar = ohos_ndk / "llvm/bin/llvm-ar"
    sysroot = ohos_ndk / "sysroot"

    wrapper_dir = MOBILE / ".build/harmony/wrappers"
    wrapper_dir.mkdir(parents=True, exist_ok=True)
    cc_wrap = wrapper_dir / "ohos-clang.sh"
    cxx_wrap = wrapper_dir / "ohos-clang++.sh"
    cc_wrap.write_text(
        f'#!/bin/sh\nexec "{clang}" --target={RUST_TARGET} --sysroot="{sysroot}" "$@"\n',
        encoding="utf-8",
    )
    cxx_wrap.write_text(
        f'#!/bin/sh\nexec "{clangxx}" --target={RUST_TARGET} --sysroot="{sysroot}" "$@"\n',
        encoding="utf-8",
    )
    cc_wrap.chmod(0o755)
    cxx_wrap.chmod(0o755)

    norm = RUST_TARGET.replace("-", "_")
    norm_upper = norm.upper()
    env = dict(base_env)
    env[f"CC_{norm}"] = str(cc_wrap)
    env[f"CXX_{norm}"] = str(cxx_wrap)
    env[f"AR_{norm}"] = str(llvm_ar)
    env[f"CARGO_TARGET_{norm_upper}_LINKER"] = str(cc_wrap)

    print(f"[build_harmony] Building Rust dazzdrop_runtime ({RUST_TARGET}, {profile})...")
    run(
        "cargo",
        "build",
        "--manifest-path",
        RUST_MANIFEST,
        "--lib",
        "--target",
        RUST_TARGET,
        "--profile",
        profile,
        env=env,
    )
    profile_dir = "debug" if profile == "dev" else profile
    lib_path = cargo_target_dir(env) / RUST_TARGET / profile_dir / "libdazzdrop_runtime.so"
    if not lib_path.is_file():
        raise FileNotFoundError(f"Expected shared library missing: {lib_path}")
    return lib_path


def patch_module_json5(module_json5: Path) -> None:
    data = json.loads(module_json5.read_text(encoding="utf-8"))
    module = data.setdefault("module", {})
    perms = module.setdefault("requestPermissions", [])
    existing = {entry.get("name") for entry in perms if isinstance(entry, dict)}
    changed = False
    for perm in OHOS_PERMISSIONS:
        if perm["name"] not in existing:
            perms.append(perm)
            changed = True
    if changed:
        module_json5.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def patch_app_host_cpp(app_host_cpp: Path) -> None:
    text = app_host_cpp.read_text(encoding="utf-8")
    if 'setenv("HOME"' in text and 'setenv("TMPDIR"' in text:
        return
    anchor = 'setenv("CFProcessPath", fakeExe.c_str(), 1);'
    if anchor not in text:
        return
    injection = (
        anchor
        + '\n    auto slash = resDir.rfind(\'/\');'
        + '\n    std::string sandboxHome = (slash != std::string::npos && slash > 0) ? resDir.substr(0, slash) : resDir;'
        + '\n    setenv("HOME", sandboxHome.c_str(), 1);'
        + '\n    std::string tmpDir = sandboxHome + "/tmp";'
        + '\n    mkdir(tmpDir.c_str(), 0700);'
        + '\n    setenv("TMPDIR", tmpDir.c_str(), 1);'
    )
    app_host_cpp.write_text(text.replace(anchor, injection, 1), encoding="utf-8")


def resolve_optional_env_defaults(env: dict[str, str]) -> Path | None:
    if not env.get("SWIFT_STATIC_LINUX_SDK"):
        for base in (
            Path.home() / "Library/org.swift.swiftpm/swift-sdks",
            Path.home() / ".swiftpm/swift-sdks",
        ):
            if base.is_dir():
                matches = sorted(base.glob("*static-linux*.artifactbundle"))
                if matches:
                    env["SWIFT_STATIC_LINUX_SDK"] = str(matches[-1])
                    break

    if not env.get("SWIFT_TOOLCHAIN_BIN"):
        toolchains_dir = Path.home() / "Library/Developer/Toolchains"
        for name in ("swift-6.4.2-RELEASE.xctoolchain", "swift-latest.xctoolchain"):
            candidate = toolchains_dir / name / "usr/bin"
            if (candidate / "swiftc").is_file():
                env["SWIFT_TOOLCHAIN_BIN"] = str(candidate)
                break

    nativeapi_candidates = [
        env.get("NATIVEAPI_SWIFT_PATH"),
        str(ROOT / "apps/desktop/.deps/libnativeapi/nativeapi/bindings/swift"),
        str(ROOT.parents[1] / "libnativeapi/nativeapi/bindings/swift"),
    ]
    for raw in nativeapi_candidates:
        if raw and (Path(raw) / "Package.swift").is_file():
            resolved = Path(raw).resolve()
            env.setdefault("NATIVEAPI_SWIFT_PATH", str(resolved))
            return resolved
    return None


def stage_ffi_headers_into_intermediates(derived_data: Path) -> bool:
    intermediates = derived_data / "Build/Intermediates.noindex"
    if not intermediates.is_dir():
        return False
    staged_any = False
    for runtime_dir in intermediates.glob(f"{APP_NAME}-*/runtime"):
        if not runtime_dir.is_dir():
            continue
        for item in FFI_INCLUDE_DIR.iterdir():
            if item.is_file():
                shutil.copy2(item, runtime_dir / item.name)
                staged_any = True
    return staged_any


def patch_cmake_lists(cmake_path: Path, runtime_so_dest: Path) -> None:
    text = cmake_path.read_text(encoding="utf-8")
    updated = text.replace(' "${SWIFT_INPUTS}/JavaScriptCore.o"', "")
    marker = "libdazzdrop_runtime.so"
    if marker not in updated:
        rel_expr = f'"${{CMAKE_CURRENT_SOURCE_DIR}}/../../../libs/{ABI}/libdazzdrop_runtime.so"'
        anchor = "libace_napi.z.so"
        if anchor not in updated:
            raise RuntimeError(f"Unexpected HarmonyOS CMakeLists.txt layout: {cmake_path}")
        updated = updated.replace(anchor, f"{rel_expr}\n  {anchor}", 1)
    if updated != text:
        cmake_path.write_text(updated, encoding="utf-8")
    if not runtime_so_dest.is_file():
        raise FileNotFoundError(f"Missing copied runtime library: {runtime_so_dest}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--configuration",
        choices=("Debug", "Release"),
        default="Debug",
        help="Build configuration (default: Debug).",
    )
    parser.add_argument(
        "--derived-data",
        default=str(DEFAULT_DERIVED_DATA),
        help="DerivedData output root (default: apps/mobile/.build/harmony).",
    )
    parser.add_argument(
        "--crossswift-path",
        default=None,
        help="Optional path to libnativeapi/crossswift checkout.",
    )
    parser.add_argument(
        "--skip-rust",
        action="store_true",
        help="Reuse previously built Rust shared library instead of running cargo build.",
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

    crossswift_root = resolve_crossswift_root(args.crossswift_path, env)
    crossxcodebuild = resolve_crossxcodebuild(crossswift_root)
    nativeapi_swift_path = resolve_optional_env_defaults(env)
    deveco_home = resolve_deveco_home(env)
    ohos_ndk = resolve_ohos_ndk(deveco_home, env)

    profile = "dev" if args.configuration == "Debug" else "release"
    if args.skip_rust:
        profile_dir = "debug" if profile == "dev" else profile
        rust_so = cargo_target_dir(env) / RUST_TARGET / profile_dir / "libdazzdrop_runtime.so"
        if not rust_so.is_file():
            raise FileNotFoundError(f"--skip-rust set but shared library is missing: {rust_so}")
    else:
        rust_so = build_rust_runtime(profile, ohos_ndk, env)

    derived_data = Path(args.derived_data).expanduser().resolve()
    harmony_dir = derived_data / "Build/Products" / args.configuration / APP_NAME
    stage_ffi_headers_into_intermediates(derived_data)

    cross_cmd: list[str | Path] = [
        crossxcodebuild,
        "-project",
        XCODEPROJ,
        "-scheme",
        APP_NAME,
        "-configuration",
        args.configuration,
        "-destination",
        "generic/platform=HarmonyOS",
        "-derivedDataPath",
        derived_data,
        "--crossswift-path",
        crossswift_root,
    ]
    if nativeapi_swift_path is not None:
        cross_cmd.extend(["--nativeapi-path", nativeapi_swift_path])
    cross_cmd.append("build")

    print("[build_harmony] Staging CrossSwift HarmonyOS project via crossxcodebuild...")
    stage_res = run(*cross_cmd, env=env, capture=True, check=False)
    if (
        not (harmony_dir / "entry/src/main/cpp/CMakeLists.txt").is_file()
        and stage_ffi_headers_into_intermediates(derived_data)
    ):
        print("[build_harmony] Retrying crossxcodebuild after staging dazzdrop_runtimeFFI headers...")
        stage_res = run(*cross_cmd, env=env, capture=True, check=False)
    if not (harmony_dir / "entry/src/main/cpp/CMakeLists.txt").is_file():
        print(stage_res.stdout, file=sys.stderr)
        raise SystemExit(stage_res.returncode or 1)

    # Copy libdazzdrop_runtime.so into entry/libs/arm64-v8a and wire CMakeLists + module.json5 + app_host.cpp.
    libs_dest = harmony_dir / "entry/libs" / ABI / "libdazzdrop_runtime.so"
    libs_dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(rust_so, libs_dest)
    llvm_strip = ohos_ndk / "llvm/bin/llvm-strip"
    if llvm_strip.is_file():
        run(llvm_strip, "--strip-debug", libs_dest, env=env)
    patch_module_json5(harmony_dir / "entry/src/main/module.json5")
    patch_app_host_cpp(harmony_dir / "entry/src/main/cpp/app_host.cpp")
    patch_cmake_lists(harmony_dir / "entry/src/main/cpp/CMakeLists.txt", libs_dest)

    if deveco_home is None:
        print(
            "[build_harmony] DevEco Studio not found; staged patched HarmonyOS project at "
            f"{harmony_dir}"
        )
        return

    node_bin = deveco_home / "tools/node/bin/node"
    hvigor_js = deveco_home / "tools/hvigor/bin/hvigorw.js"
    java_home = deveco_home / "jbr/Contents/Home"
    hv_env = dict(env)
    hv_env["DEVECO_SDK_HOME"] = str(deveco_home / "sdk")
    hv_env["JAVA_HOME"] = str(java_home)
    hv_env["PATH"] = os.pathsep.join(
        [
            str(deveco_home / "tools/node/bin"),
            str(deveco_home / "tools/ohpm/bin"),
            str(java_home / "bin"),
            hv_env.get("PATH", ""),
        ]
    )

    print("[build_harmony] Assembling HarmonyOS HAP via hvigorw...")
    run(
        node_bin,
        hvigor_js,
        "--mode",
        "module",
        "-p",
        "product=default",
        "assembleHap",
        "--no-daemon",
        cwd=harmony_dir,
        env=hv_env,
    )

    hap_src = harmony_dir / "entry/build/default/outputs/default/entry-default-unsigned.hap"
    if not hap_src.is_file():
        raise FileNotFoundError(f"Expected HAP missing: {hap_src}")
    final_hap = harmony_dir / f"{APP_NAME}.hap"
    shutil.copy2(hap_src, final_hap)
    size_mb = final_hap.stat().st_size / (1024 * 1024)
    print(f"[build_harmony] Built {final_hap} ({size_mb:.1f} MB)")


if __name__ == "__main__":
    main()
