#!/usr/bin/env python3
"""Build DazzDrop.apk for Android with live Rust dazzdrop_runtime via CrossSwift."""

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
XCODEPROJ = MOBILE / "DazzDrop.xcodeproj"
DEFAULT_DERIVED_DATA = MOBILE / ".build/android"
PACKAGE_NAME = "io.dazzlabs.dazzdrop"
APP_NAME = "DazzDrop"

ABI_CONFIG = {
    "arm64-v8a": {
        "rust_target": "aarch64-linux-android",
        "swift_arch": "aarch64",
        "ndk_triple": "aarch64-linux-android",
    },
    "x86_64": {
        "rust_target": "x86_64-linux-android",
        "swift_arch": "x86_64",
        "ndk_triple": "x86_64-linux-android",
    },
}


def ensure_tool_paths(env: dict[str, str]) -> None:
    extras = [
        str(Path.home() / ".cargo/bin"),
        str(Path.home() / ".local/bin"),
        "/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home/bin",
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


def resolve_android_sdk(env: dict[str, str]) -> Path:
    candidates = [
        env.get("ANDROID_HOME"),
        env.get("ANDROID_SDK_ROOT"),
        str(Path.home() / "Library/Android/sdk"),
        str(Path.home() / "Android/Sdk"),
    ]
    for raw in candidates:
        if raw and Path(raw).is_dir():
            return Path(raw).resolve()
    raise FileNotFoundError(
        "Android SDK not found. Set ANDROID_HOME or install under ~/Library/Android/sdk."
    )


def ndk_major_version(ndk_dir: Path) -> int:
    props = ndk_dir / "source.properties"
    if not props.is_file():
        return 0
    for line in props.read_text(encoding="utf-8", errors="ignore").splitlines():
        if line.startswith("Pkg.Revision"):
            _, _, value = line.partition("=")
            digits = "".join(ch for ch in value.strip().split(".")[0] if ch.isdigit())
            return int(digits) if digits else 0
    return 0


def resolve_android_ndk(sdk_dir: Path, crossswift_root: Path, env: dict[str, str]) -> tuple[Path, Path]:
    candidates: list[Path] = []
    for key in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"):
        if val := env.get(key):
            candidates.append(Path(val).expanduser())
    cached_tools = crossswift_root / ".build/android-tools"
    if cached_tools.is_dir():
        candidates.extend(
            sorted(
                (p for p in cached_tools.iterdir() if p.name.startswith("android-ndk-")),
                reverse=True,
            )
        )
    ndk_parent = sdk_dir / "ndk"
    if ndk_parent.is_dir():
        candidates.extend(sorted(ndk_parent.iterdir(), reverse=True))

    # Swift 6.4.2 Android runtime requires NDK r30+.
    for candidate in candidates:
        if not candidate.is_dir() or ndk_major_version(candidate) < 30:
            continue
        prebuilt_parent = candidate / "toolchains/llvm/prebuilt"
        if not prebuilt_parent.is_dir():
            continue
        for prebuilt in sorted(prebuilt_parent.iterdir()):
            if (prebuilt / "bin/llvm-strip").is_file():
                return candidate.resolve(), prebuilt.resolve()

    raise FileNotFoundError(
        "Android NDK r30+ with llvm-strip not found. Install NDK r30+ under ANDROID_HOME/ndk or set ANDROID_NDK_HOME."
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


def resolve_swift_toolchain(env: dict[str, str]) -> tuple[Path, str]:
    # Discover installed Android Swift SDK first so we match its exact toolchain version.
    sdks_dir = Path.home() / "Library/org.swift.swiftpm/swift-sdks"
    android_sdks: list[str] = []
    if sdks_dir.is_dir():
        for bundle in sorted(sdks_dir.glob("*android*.artifactbundle"), reverse=True):
            android_sdks.append(bundle.name.removesuffix(".artifactbundle"))

    toolchains_root = Path.home() / "Library/Developer/Toolchains"
    swift_bin: Path | None = None
    if explicit := env.get("SWIFT_ANDROID_TOOLCHAIN"):
        candidate = Path(explicit) / "usr/bin/swift"
        if candidate.is_file():
            swift_bin = candidate

    if swift_bin is None and android_sdks and toolchains_root.is_dir():
        for sdk_id in android_sdks:
            prefix = sdk_id.removesuffix("_android")
            candidate = toolchains_root / f"{prefix}.xctoolchain/usr/bin/swift"
            if candidate.is_file():
                swift_bin = candidate
                break

    if swift_bin is None and toolchains_root.is_dir():
        versioned = sorted(
            (
                tc
                for tc in toolchains_root.glob("swift-*.xctoolchain")
                if tc.name != "swift-latest.xctoolchain" and not tc.is_symlink()
            ),
            reverse=True,
        )
        for tc in versioned:
            candidate = tc / "usr/bin/swift"
            if candidate.is_file():
                swift_bin = candidate
                break

    if swift_bin is None:
        found = shutil.which("swift", path=env.get("PATH"))
        if not found:
            raise FileNotFoundError("Swift toolchain not found.")
        swift_bin = Path(found)

    if not android_sdks:
        sdk_list = run(swift_bin, "sdk", "list", env=env, capture=True).stdout.splitlines()
        android_sdks = [line.strip() for line in sdk_list if "android" in line.lower()]
    if not android_sdks:
        raise FileNotFoundError(
            "No Swift Android SDK installed. Install a swift-*-android artifactbundle first."
        )
    return swift_bin, android_sdks[0]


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
    abi: str,
    api_level: int,
    profile: str,
    llvm_prebuilt: Path,
    base_env: dict[str, str],
) -> Path:
    cfg = ABI_CONFIG[abi]
    rust_target = cfg["rust_target"]
    ndk_triple = cfg["ndk_triple"]
    norm = rust_target.replace("-", "_")
    norm_upper = norm.upper()
    ndk_bin = llvm_prebuilt / "bin"
    clang = ndk_bin / f"{ndk_triple}{api_level}-clang"
    clangxx = ndk_bin / f"{ndk_triple}{api_level}-clang++"
    llvm_ar = ndk_bin / "llvm-ar"
    if not clang.is_file():
        raise FileNotFoundError(f"NDK clang wrapper missing: {clang}")

    env = dict(base_env)
    env[f"CC_{norm}"] = str(clang)
    env[f"CXX_{norm}"] = str(clangxx)
    env[f"AR_{norm}"] = str(llvm_ar)
    env[f"CARGO_TARGET_{norm_upper}_LINKER"] = str(clang)

    print(f"[build_android] Building Rust dazzdrop_runtime ({rust_target}, {profile})...")
    run(
        "cargo",
        "build",
        "--manifest-path",
        RUST_MANIFEST,
        "--lib",
        "--target",
        rust_target,
        "--profile",
        profile,
        env=env,
    )
    profile_dir = "debug" if profile == "dev" else profile
    lib_path = cargo_target_dir(env) / rust_target / profile_dir / "libdazzdrop_runtime.a"
    if not lib_path.is_file():
        raise FileNotFoundError(f"Expected staticlib missing: {lib_path}")
    return lib_path


def find_staged_intermediate_dir(derived_data: Path) -> Path:
    intermediates = derived_data / "Build/Intermediates.noindex"
    candidates = sorted(
        (
            p
            for p in intermediates.glob(f"{APP_NAME}-*")
            if p.is_dir() and (p / "Package.swift").is_file()
        ),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )
    if not candidates:
        raise FileNotFoundError(
            f"No staged {APP_NAME} SwiftPM package found under {intermediates}."
        )
    return candidates[0]


def patch_staged_package_swift(package_swift: Path, rust_staticlib: Path) -> None:
    text = package_swift.read_text(encoding="utf-8")
    lib_entry = f'"{rust_staticlib.resolve()}"'
    if lib_entry in text:
        return
    marker = ".unsafeFlags(["
    if marker not in text:
        raise RuntimeError(f"Unexpected Package.swift layout (missing {marker}): {package_swift}")
    updated = text.replace(marker, f"{marker}{lib_entry}, ", 1)
    package_swift.write_text(updated, encoding="utf-8")


def write_if_changed(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.is_file() and path.read_text(encoding="utf-8") == content:
        return
    path.write_text(content, encoding="utf-8")


def stage_gradle_project(
    *,
    stage_dir: Path,
    dest_dir: Path,
    crossswift_root: Path,
    sdk_dir: Path,
    abi: str,
    stripped_so: Path,
    stripped_cxx: Path,
    swift_api_level: int,
) -> None:
    app_dir = dest_dir / "app"
    main_dir = app_dir / "src/main"
    kotlin_root = main_dir / "kotlin"
    app_kotlin = kotlin_root / Path(*PACKAGE_NAME.split("."))
    jni_dest = main_dir / "jniLibs" / abi
    assets_res = main_dir / "assets/Resources"
    res_values = main_dir / "res/values"
    res_mipmap = main_dir / "res/mipmap-xxhdpi"

    for d in (app_kotlin, jni_dest, assets_res, res_values, res_mipmap):
        d.mkdir(parents=True, exist_ok=True)

    shutil.copy2(stripped_so, jni_dest / f"lib{APP_NAME}.so")
    shutil.copy2(stripped_cxx, jni_dest / "libc++_shared.so")

    src_res = stage_dir / "AssetsStaging/Resources"
    has_icon = False
    if src_res.is_dir():
        shutil.copytree(src_res, assets_res, dirs_exist_ok=True)
        icon = src_res / "AppIcon.png"
        if icon.is_file():
            shutil.copy2(icon, res_mipmap / "ic_launcher.png")
            has_icon = True

    host_kt_src = crossswift_root / "Sources/CrossSwiftUI/Android/Kotlin/dev/crossswiftui/android"
    if not host_kt_src.is_dir():
        raise FileNotFoundError(f"Missing CrossSwiftUI Android Kotlin host: {host_kt_src}")
    shutil.copytree(host_kt_src, kotlin_root / "dev/crossswiftui/android", dirs_exist_ok=True)

    wrapper_src = crossswift_root / "Sources/CrossXcodeBuild/Android/GradleWrapper"
    for rel in (
        "gradlew",
        "gradlew.bat",
        "gradle/wrapper/gradle-wrapper.jar",
        "gradle/wrapper/gradle-wrapper.properties",
    ):
        s = wrapper_src / rel
        d = dest_dir / rel
        if s.is_file():
            d.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(s, d)
    gradlew = dest_dir / "gradlew"
    if gradlew.is_file():
        gradlew.chmod(0o755)

    write_if_changed(
        dest_dir / "settings.gradle",
        f"""pluginManagement {{
    repositories {{
        google()
        mavenCentral()
        gradlePluginPortal()
    }}
}}

dependencyResolutionManagement {{
    repositories {{
        google()
        mavenCentral()
    }}
}}

rootProject.name = '{APP_NAME}'
include ':app'
""",
    )

    write_if_changed(
        dest_dir / "gradle.properties",
        """android.useAndroidX=true
org.gradle.jvmargs=-Xmx2g -Dfile.encoding=UTF-8
""",
    )

    write_if_changed(dest_dir / "local.properties", f"sdk.dir={sdk_dir}\n")

    write_if_changed(
        app_dir / "build.gradle",
        f"""plugins {{
    id 'com.android.application' version '9.0.1'
    id 'org.jetbrains.kotlin.plugin.compose' version '2.2.10'
}}

android {{
    namespace = '{PACKAGE_NAME}'
    compileSdk = 36

    defaultConfig {{
        applicationId = '{PACKAGE_NAME}'
        minSdk = {swift_api_level}
        targetSdk = 36
        versionCode = 1
        versionName = '0.1.0'
        ndk.abiFilters.addAll(['{abi}'])
    }}

    buildTypes {{
        release {{
            signingConfig = signingConfigs.debug
        }}
    }}

    compileOptions {{
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }}

    buildFeatures {{
        compose = true
    }}
}}

dependencies {{
    implementation platform('androidx.compose:compose-bom:2026.03.01')
    implementation 'androidx.compose.material3:material3'
    implementation 'androidx.activity:activity-compose:1.11.0'
    implementation 'androidx.navigation:navigation-compose:2.9.7'
}}
""",
    )

    icon_attr = '\n        android:icon="@mipmap/ic_launcher"' if has_icon else ""
    write_if_changed(
        main_dir / "AndroidManifest.xml",
        f"""<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <uses-permission android:name="android.permission.INTERNET" />
    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
    <uses-permission android:name="android.permission.ACCESS_WIFI_STATE" />
    <uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE" />
    <application
        android:label="{APP_NAME}"{icon_attr}
        android:usesCleartextTraffic="true"
        android:theme="@style/AppTheme">
        <activity
            android:name=".MainActivity"
            android:exported="true"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|uiMode|keyboard|keyboardHidden|density"
            android:windowSoftInputMode="adjustResize">
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>
</manifest>
""",
    )

    write_if_changed(
        res_values / "styles.xml",
        """<?xml version="1.0" encoding="utf-8"?>
<resources>
    <style name="AppTheme" parent="android:style/Theme.Material.Light.NoActionBar">
        <item name="android:statusBarColor">@android:color/transparent</item>
        <item name="android:navigationBarColor">@android:color/transparent</item>
        <item name="android:windowLightStatusBar">true</item>
        <item name="android:windowLayoutInDisplayCutoutMode">shortEdges</item>
    </style>
</resources>
""",
    )

    write_if_changed(
        app_kotlin / "MainActivity.kt",
        f"""package {PACKAGE_NAME}

import android.content.Context
import android.content.res.AssetManager
import android.graphics.Color as AndroidColor
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.system.Os
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.core.view.WindowCompat
import dev.crossswiftui.android.SwiftUIComposeHost
import java.io.File
import java.util.Locale

class MainActivity : ComponentActivity() {{
    private lateinit var host: SwiftUIComposeHost
    private var multicastLock: WifiManager.MulticastLock? = null

    override fun onCreate(savedInstanceState: Bundle?) {{
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.auto(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.auto(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT),
        )
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {{
            window.attributes = window.attributes.apply {{
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            }}
        }} else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {{
            window.attributes = window.attributes.apply {{
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }}
        }}
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {{
            window.isNavigationBarContrastEnforced = false
            window.isStatusBarContrastEnforced = false
        }}

        val resourcesDir = File(filesDir, "CrossSwiftResources")
        extractAssetsRecursively(assets, "Resources", resourcesDir)
        Os.setenv("CROSS_SWIFTUI_RESOURCES_DIR", resourcesDir.absolutePath, true)
        Os.setenv("CROSS_SWIFTUI_LANGUAGE", Locale.getDefault().toLanguageTag(), true)
        Os.setenv("TZ", java.util.TimeZone.getDefault().id, true)
        Os.setenv("HOME", filesDir.absolutePath, true)
        Os.setenv("TMPDIR", cacheDir.absolutePath, true)

        try {{
            val wifiManager = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            multicastLock = wifiManager?.createMulticastLock("dazzdrop-mdns")?.apply {{
                setReferenceCounted(false)
                acquire()
            }}
        }} catch (_: Throwable) {{
        }}

        host = SwiftUIComposeHost(nativeCreate())
        setContent {{
            val systemDark = isSystemInDarkTheme()
            val colors = host.resolveMaterialColorScheme(systemDark)
            val effectiveDark = host.themeDark ?: systemDark
            val surfaceBg = if (effectiveDark) Color.Black else Color(0xFFF2F2F7)
            val effectiveBg = host.rootBackground ?: surfaceBg
            val useDarkStatusBars = effectiveBg.luminance() < 0.5f
            val useDarkNavBars = effectiveBg.luminance() < 0.5f
            LaunchedEffect(useDarkStatusBars, useDarkNavBars) {{
                val statusStyle = if (useDarkStatusBars) {{
                    SystemBarStyle.dark(AndroidColor.TRANSPARENT)
                }} else {{
                    SystemBarStyle.light(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT)
                }}
                val navStyle = if (useDarkNavBars) {{
                    SystemBarStyle.dark(AndroidColor.TRANSPARENT)
                }} else {{
                    SystemBarStyle.light(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT)
                }}
                enableEdgeToEdge(statusBarStyle = statusStyle, navigationBarStyle = navStyle)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {{
                    window.isNavigationBarContrastEnforced = false
                    window.isStatusBarContrastEnforced = false
                }}
                WindowCompat.getInsetsController(window, window.decorView).apply {{
                    isAppearanceLightStatusBars = !useDarkStatusBars
                    isAppearanceLightNavigationBars = !useDarkNavBars
                }}
            }}
            val bottomNavInset = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
            MaterialTheme(colorScheme = colors) {{
                Surface(Modifier.fillMaxSize(), color = effectiveBg) {{
                    host.Content(
                        modifier = Modifier
                            .fillMaxSize()
                            .imePadding(),
                        bottomSystemBarInset = bottomNavInset,
                    )
                }}
            }}
        }}
    }}

    private fun extractAssetsRecursively(assetManager: AssetManager, assetPath: String, dest: File) {{
        val children = assetManager.list(assetPath) ?: return
        if (children.isEmpty()) {{
            dest.parentFile?.mkdirs()
            assetManager.open(assetPath).use {{ input ->
                dest.outputStream().use {{ output -> input.copyTo(output) }}
            }}
        }} else {{
            dest.mkdirs()
            for (child in children) {{
                extractAssetsRecursively(assetManager, "$assetPath/$child", File(dest, child))
            }}
        }}
    }}

    override fun onDestroy() {{
        try {{
            if (multicastLock?.isHeld == true) {{
                multicastLock?.release()
            }}
        }} catch (_: Throwable) {{
        }}
        host.close()
        super.onDestroy()
    }}

    private external fun nativeCreate(): Long

    companion object {{
        init {{
            System.loadLibrary("{APP_NAME}")
        }}
    }}
}}
""",
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--configuration",
        choices=("Debug", "Release"),
        default="Debug",
        help="Build configuration (default: Debug).",
    )
    parser.add_argument(
        "--abi",
        choices=tuple(ABI_CONFIG.keys()),
        default="arm64-v8a",
        help="Target Android ABI (default: arm64-v8a).",
    )
    parser.add_argument(
        "--api-level",
        type=int,
        default=28,
        help="Android API level for Rust NDK cross-compilation (default: 28).",
    )
    parser.add_argument(
        "--swift-api-level",
        type=int,
        default=23,
        help="Android API level for Swift triple and Gradle minSdk (default: 23).",
    )
    parser.add_argument(
        "--derived-data",
        default=str(DEFAULT_DERIVED_DATA),
        help="DerivedData output root (default: apps/mobile/.build/android).",
    )
    parser.add_argument(
        "--crossswift-path",
        default=None,
        help="Optional path to libnativeapi/crossswift checkout.",
    )
    parser.add_argument(
        "--skip-rust",
        action="store_true",
        help="Reuse previously built Rust staticlib instead of running cargo build.",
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

    sdk_dir = resolve_android_sdk(env)
    crossswift_root = resolve_crossswift_root(args.crossswift_path, env)
    ndk_dir, llvm_prebuilt = resolve_android_ndk(sdk_dir, crossswift_root, env)
    crossxcodebuild = resolve_crossxcodebuild(crossswift_root)
    swift_bin, android_swift_sdk = resolve_swift_toolchain(env)

    env["ANDROID_HOME"] = str(sdk_dir)
    env["ANDROID_NDK_HOME"] = str(ndk_dir)
    env["ANDROID_NDK_ROOT"] = str(ndk_dir)
    env["CROSS_SWIFTUI_ANDROID"] = "1"

    profile = "dev" if args.configuration == "Debug" else "release"
    if args.skip_rust:
        rust_target = ABI_CONFIG[args.abi]["rust_target"]
        profile_dir = "debug" if profile == "dev" else profile
        rust_staticlib = cargo_target_dir(env) / rust_target / profile_dir / "libdazzdrop_runtime.a"
        if not rust_staticlib.is_file():
            raise FileNotFoundError(
                f"--skip-rust set but staticlib is missing: {rust_staticlib}"
            )
    else:
        rust_staticlib = build_rust_runtime(
            args.abi, args.api_level, profile, llvm_prebuilt, env
        )

    derived_data = Path(args.derived_data).expanduser().resolve()

    # 1. Run crossxcodebuild to stage sources, assets, resources, and Package.swift.
    # CrossXcodeBuild does not yet inject Rust staticlibs for Android, so link may fail on first pass;
    # we immediately patch the staged Package.swift with libdazzdrop_runtime.a and link via SwiftPM.
    print("[build_android] Staging CrossSwift Android package via crossxcodebuild...")
    stage_res = run(
        crossxcodebuild,
        "-project",
        XCODEPROJ,
        "-scheme",
        APP_NAME,
        "-configuration",
        args.configuration,
        "-destination",
        "generic/platform=Android",
        "-derivedDataPath",
        derived_data,
        "--crossswift-path",
        crossswift_root,
        "build",
        env=env,
        capture=True,
        check=False,
    )
    stage_dir = find_staged_intermediate_dir(derived_data)
    if stage_res.returncode != 0 and "undefined symbol" not in stage_res.stdout and "uniffi_dazzdrop_runtime" not in stage_res.stdout:
        print(stage_res.stdout, file=sys.stderr)
        raise SystemExit(stage_res.returncode)

    # 2. Link libdazzdrop_runtime.a into libDazzDrop.so.
    patch_staged_package_swift(stage_dir / "Package.swift", rust_staticlib)
    swift_arch = ABI_CONFIG[args.abi]["swift_arch"]
    swift_cfg = args.configuration.lower()
    scratch_path = stage_dir / ".b" / f"android-{args.abi}"
    swift_args: list[str | Path] = [
        swift_bin,
        "build",
        "--package-path",
        stage_dir,
        "--scratch-path",
        scratch_path,
        "--swift-sdk",
        android_swift_sdk,
        "--triple",
        f"{swift_arch}-unknown-linux-android{args.swift_api_level}",
        "--static-swift-stdlib",
        "--configuration",
        swift_cfg,
        "--product",
        APP_NAME,
    ]
    if args.configuration == "Release":
        swift_args.extend(
            [
                "-Xswiftc",
                "-Osize",
                "-Xswiftc",
                "-Xllvm",
                "-Xswiftc",
                "-function-sections",
                "-Xswiftc",
                "-Xllvm",
                "-Xswiftc",
                "-data-sections",
            ]
        )

    print(f"[build_android] Linking lib{APP_NAME}.so ({args.abi}, {args.configuration})...")
    run(*swift_args, cwd=stage_dir, env=env)
    bin_dir = Path(
        run(*swift_args, "--show-bin-path", cwd=stage_dir, env=env, capture=True)
        .stdout.splitlines()[-1]
        .strip()
    )
    built_so = bin_dir / f"lib{APP_NAME}.so"
    if not built_so.is_file():
        raise FileNotFoundError(f"Expected shared library missing: {built_so}")

    # 3. Strip native libraries.
    strip_bin = llvm_prebuilt / "bin/llvm-strip"
    jni_stage = stage_dir / "jniLibs" / args.abi
    jni_stage.mkdir(parents=True, exist_ok=True)
    stripped_so = jni_stage / f"lib{APP_NAME}.so"
    stripped_cxx = jni_stage / "libc++_shared.so"
    cxx_src = llvm_prebuilt / f"sysroot/usr/lib/{ABI_CONFIG[args.abi]['ndk_triple']}/libc++_shared.so"
    run(strip_bin, "--strip-debug", "-o", stripped_so, built_so, env=env)
    run(strip_bin, "--strip-debug", "-o", stripped_cxx, cxx_src, env=env)

    # 4. Stage Gradle project with network/mDNS permissions, HOME/TMPDIR, and MulticastLock.
    gradle_dir = derived_data / "Build/Products" / args.configuration / APP_NAME
    stage_gradle_project(
        stage_dir=stage_dir,
        dest_dir=gradle_dir,
        crossswift_root=crossswift_root,
        sdk_dir=sdk_dir,
        abi=args.abi,
        stripped_so=stripped_so,
        stripped_cxx=stripped_cxx,
        swift_api_level=args.swift_api_level,
    )

    # 5. Assemble APK via Gradle.
    gradle_task = "assembleDebug" if args.configuration == "Debug" else "assembleRelease"
    apk_rel = (
        "app/build/outputs/apk/debug/app-debug.apk"
        if args.configuration == "Debug"
        else "app/build/outputs/apk/release/app-release.apk"
    )
    print(f"[build_android] Running ./gradlew {gradle_task}...")
    run(gradle_dir / "gradlew", gradle_task, cwd=gradle_dir, env=env)

    built_apk = gradle_dir / apk_rel
    final_apk = gradle_dir / f"{APP_NAME}.apk"
    shutil.copy2(built_apk, final_apk)
    size_mb = final_apk.stat().st_size / (1024 * 1024)
    print(f"[build_android] Built {final_apk} ({size_mb:.1f} MB)")


if __name__ == "__main__":
    main()
