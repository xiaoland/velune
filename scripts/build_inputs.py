
import hashlib
import os
import subprocess
import sys
from pathlib import Path

from build_source import digest, ignored_source_path, is_git_checkout, snapshot_identity

DESKTOP_RUNTIME_CRATES = ("agent-runtime", "ai-provider", "application", "gateway")
MOBILE_BINDINGS = {
    ("ios", "iphonesimulator"): ("aarch64-apple-ios-sim", "remote"),
    ("ios", "iphoneos"): ("aarch64-apple-ios", "remote"),
    ("android", "default"): ("aarch64-linux-android", "remote"),
    ("android", "diagnostics"): ("aarch64-linux-android", "remote-diagnostics"),
    ("android", "emulator"): ("x86_64-linux-android", "remote"),
    ("android", "emulator-diagnostics"): ("x86_64-linux-android", "remote-diagnostics"),
}
CLOUDFLARE_TEMPLATE = Path("services/cloudflare-sandbox")
CLOUDFLARE_TEMPLATE_ROOT_FILES = {
    ".dockerignore", "wrangler.jsonc", "package.json", "package-lock.json",
    "tsconfig.json", "Dockerfile",
}
CLOUDFLARE_TEMPLATE_DIRS = {"src", "container"}
CLOUDFLARE_CACHE_DIRS = {"node_modules", "dist", "build", "build-output", "coverage", "__pycache__"}


def cloudflare_template_entry(relative, directory=False):
    parts = relative.parts
    if len(parts) == 1:
        return parts[0] in (CLOUDFLARE_TEMPLATE_DIRS if directory else CLOUDFLARE_TEMPLATE_ROOT_FILES)
    return (parts[0] in CLOUDFLARE_TEMPLATE_DIRS
            and all(not part.startswith(".") and part not in CLOUDFLARE_CACHE_DIRS for part in parts[1:])
            and (directory or relative.suffix in {".ts", ".mjs"}))


def native_source_inputs():
    return ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo", "packages", "tools", "third-party",
            "scripts/build-support.py", "scripts/build_inputs.py", "scripts/build_source.py"]


def source_inputs(platform):
    paths = native_source_inputs()
    if platform in ("android-native", "acceptance-bindings"):
        paths.append("app/remote-relay/Cargo.toml")
        if platform == "android-native":
            paths += ["LICENSE", "app/android/licenses", "scripts/android-licenses.py", "scripts/build-android-native.sh"]
        return paths
    paths += ["version.txt", "LICENSE", "app/i18n", f"app/{platform}", "scripts/build_lock.py",
              "scripts/android-licenses.py", "app/android/licenses", "scripts/version.py"]
    if platform in ("macos", "windows"):
        paths += ["THIRD_PARTY_NOTICES.md", "scripts/install-runtime-support.sh", "scripts/install-xurl.py"]
    if platform in ("macos", "ios"):
        paths += ["scripts/apple_builder.py", "scripts/build-ipad.py", "scripts/ipad_builder", "scripts/remote_apple.py", "scripts/remote_apple_worker.py", "scripts/apple_cross_cc.py",
                  "scripts/apple_link_inputs.py", "scripts/remote_build.py", "scripts/remote_build_worker.py"]
    if platform == "macos":
        paths = ["app/mac" if p == "app/macos" else p for p in paths]
        paths += ["Package.swift", "Package.resolved", "assets", "scripts/build-macos.sh", "scripts/macos_build.py", "scripts/macos_manifest.py", "scripts/macos-info.plist", "scripts/macos_identity.py", "scripts/macos_slots.py", "scripts/macos_signing.py", "scripts/render-app-icon.swift", "scripts/quit-macos.swift",
                  "scripts/install-hapi-tunwg.sh", "scripts/hapi-relay-supervisor.c", "scripts/install-xurl.sh", "scripts/macos-swbuild.py",
                  CLOUDFLARE_TEMPLATE.as_posix()]
    elif platform == "windows":
        paths += ["global.json", ".gitattributes", "assets", "app/mac/Licenses", "scripts/build-windows.ps1", "scripts/render-windows-icon.ps1",
                  "scripts/dotnet-licenses.py", "scripts/install-xurl.ps1"]
    elif platform == "ios":
        paths += ["app/mac/Licenses", "app/mac/L10n.swift", "app/mac/ClientTelemetry.swift", "app/mac/TelemetryExporters.swift", "app/mac/RemoteNetworkSettings.swift", "app/mac/SideChatIcon.swift", "app/mac/WorkspaceModel/PaneLayout.swift", "app/mac/TranscriptRendering/TranscriptMarkdownDocument.swift", "scripts/build-ios.sh", "scripts/build-ios-native.sh", "scripts/ios_licenses.py"]
    if platform == "android":
        paths += ["scripts/build-android.sh", "scripts/build-android-native.sh", "scripts/android_lint_metadata.py",
                  "scripts/remote_android.py", "scripts/remote-android-build.sh",
                  "scripts/remote_build.py", "scripts/remote_build_worker.py"]
    return paths


def is_build_input(platform, relative):
    if platform == "macos" and relative.startswith(CLOUDFLARE_TEMPLATE.as_posix() + "/"):
        return cloudflare_template_entry(Path(relative).relative_to(CLOUDFLARE_TEMPLATE))
    filename = relative.rsplit("/", 1)[-1]
    if filename in ("README.md", "AGENTS.md", "AGENTS.local.md"):
        return False
    return (platform not in ("ios", "android", "android-native") or filename in ("Cargo.toml", "uniffi.toml")
            or not relative.startswith(tuple(f"packages/{crate}/" for crate in DESKTOP_RUNTIME_CRATES)))


def android_ndk():
    sdk = os.environ.get("ANDROID_SDK_ROOT") or os.environ.get("ANDROID_HOME")
    if not sdk:
        sdk = Path.home() / ("Library/Android/sdk" if sys.platform == "darwin" else "Android/Sdk")
    return Path(os.environ.get("ANDROID_NDK_HOME") or os.environ.get("ANDROID_NDK_ROOT")
                or Path(sdk) / "ndk" / (os.environ.get("ANDROID_NDK_VERSION") or "30.0.14904198")).resolve()


def selected_source_paths(root, platform):
    paths = source_inputs(platform)
    if is_git_checkout(root):
        output = subprocess.check_output(["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", *paths], cwd=root)
        selected = [os.fsdecode(name) for name in sorted(set(output.split(b"\0")) - {b""})]
    else:
        # A remote archive can change provenance when only Kotlin inputs changed.
        if platform != "android-native":
            paths += ["SOURCE-ARCHIVE.json"]
        if platform not in ("android-native", "acceptance-bindings"):
            paths += ["android-sources", "swift-sources", "npm-sources"]
        selected = []
        for entry in paths:
            path = root / entry
            if path.is_symlink() or path.is_file():
                selected.append(entry)
            elif path.is_dir():
                for directory, folders, files in os.walk(path, followlinks=False):
                    base = Path(directory)
                    relative_base = base.relative_to(root).as_posix()
                    prefix = "" if relative_base == "." else relative_base + "/"
                    folders[:] = [name for name in folders if not ignored_source_path(prefix + name)]
                    links = [name for name in folders if (base / name).is_symlink()]
                    folders[:] = [name for name in folders if name not in links]
                    selected.extend((base / name).relative_to(root).as_posix() for name in files + links)
    return sorted(set(selected))


def source_snapshot(root, platform, native_profile=None, environment=None):
    environment = os.environ if environment is None else environment
    selected = selected_source_paths(root, platform)
    snapshot = {}
    for key in selected:
        path = root / key
        if not is_build_input(platform, key):
            continue
        if path.is_symlink():
            info = path.lstat()
            snapshot[key] = [os.readlink(path), info.st_mtime_ns, info.st_ino]
        elif path.is_file():
            info = path.stat()
            snapshot[key] = [digest(path), info.st_mtime_ns, info.st_size, info.st_ino]
        else:
            snapshot[key] = ["missing"]
    common = ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "GO", "CC",
              "SDKROOT", "MACOSX_DEPLOYMENT_TARGET", "IPHONEOS_DEPLOYMENT_TARGET", "VELUNE_RELAYKIT_CC")
    if native_profile is None:
        names = (*common, "CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_DEV_OPT_LEVEL", "CARGO_PROFILE_DEV_INCREMENTAL",
                 "ANDROID_NDK_HOME", "VELUNE_BUILD_NUMBER", "VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING")
        signing_names = ("ANDROID_RELEASE_KEYSTORE_PATH", "ANDROID_RELEASE_STORE_PASSWORD", "ANDROID_RELEASE_KEY_ALIAS", "ANDROID_RELEASE_KEY_PASSWORD")
        signing_active = all(environment.get(name) for name in signing_names)
        snapshot["env:ANDROID_RELEASE_SIGNING_ACTIVE"] = hashlib.sha256(str(signing_active).lower().encode()).hexdigest()
    else:
        prefix = f"CARGO_PROFILE_{native_profile.upper()}_"
        names = (*common, "RUSTC", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_TARGET",
                 *(name for name in environment if name.startswith((prefix, "CARGO_TARGET_"))))
    for key in names:
        snapshot["env:" + key] = hashlib.sha256(environment.get(key, "").encode()).hexdigest()
    return snapshot


def source_identity(root, platform):
    return snapshot_identity(source_snapshot(root, platform))


def native_source_snapshot(root, platform, profile, environment=None):
    android = platform == "android"
    snapshot = source_snapshot(root, "android-native" if android else "acceptance-bindings", native_profile=profile, environment=environment)
    if android:
        ndk = android_ndk()
        revision = ndk / "source.properties"
        snapshot["ndk"] = [str(ndk), digest(revision) if revision.is_file() else None]
        snapshot.pop("env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", None)
        snapshot.pop("env:CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER", None)
    return snapshot


def native_source_identity(root, platform, profile, variant):
    config = MOBILE_BINDINGS[platform, variant] if platform == "android" else ("host", "default")
    snapshot = native_source_snapshot(root, platform, profile)
    return {"platform": platform, "profile": profile, "variant": variant, "config": list(config),
            "identity": snapshot_identity(snapshot)}



def content_canonical_value(value):
    if isinstance(value, dict):
        return {key: content_canonical_value(item) for key, item in value.items()}
    if not isinstance(value, list):
        return value
    if value == ["missing"]:
        return value
    if value and value[0] == "file" and len(value) >= 3 and isinstance(value[1], str) and len(value[1]) == 64:
        return ["file", value[1], value[2]]
    if value and value[0] == "dir":
        return ["dir"]
    if value and value[0] == "link" and len(value) >= 2:
        return ["link", value[1]]
    if value and value[0] == "other" and len(value) >= 2:
        return ["other", value[1]]
    if len(value) == 4 and isinstance(value[0], str) and len(value[0]) == 64:
        return ["file", value[0], value[2]]
    if len(value) == 3:
        return ["symlink", value[0]]
    if len(value) == 6 and isinstance(value[0], str) and isinstance(value[5], str) and len(value[5]) == 64:
        return ["file-record", value[0], value[2], value[5]]
    return value


def content_snapshot_identity(snapshot):
    """Content identity of a source snapshot, without worktree-local inode or mtime metadata."""
    return snapshot_identity({key: content_canonical_value(value) for key, value in snapshot.items()})


def add_file_snapshot(snapshot, root, relative):
    path = root / relative
    if path.is_symlink():
        info = path.lstat()
        snapshot[relative] = [os.readlink(path), info.st_mtime_ns, info.st_ino]
    elif path.is_file():
        info = path.stat()
        snapshot[relative] = [digest(path), info.st_mtime_ns, info.st_size, info.st_ino]
    else:
        snapshot[relative] = ["missing"]


MACOS_NATIVE_EXTRA_FILES = (
    "LICENSE",
    "scripts/android-licenses.py",
    "scripts/build-macos.sh",
    "scripts/macos_native_cache.py",
    "scripts/admission-bin/mktemp",
)
MACOS_REMOTE_EXTRA_FILES = (
    "scripts/remote_apple.py", "scripts/remote_apple_worker.py", "scripts/apple_cross_cc.py",
    "scripts/apple_link_inputs.py", "scripts/remote_build.py", "scripts/remote_build_worker.py",
)
MACOS_NATIVE_EXTRA_DIRS = ("app/android/licenses",)

MACOS_NATIVE_ENV = (
    "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "CARGO_BUILD_TARGET",
    "CARGO_BUILD_RUSTFLAGS", "CARGO_BUILD_INCREMENTAL", "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
    "GOEXPERIMENT", "GOOS", "GOARCH",
    "CGO_ENABLED", "CGO_CFLAGS", "CGO_CPPFLAGS", "CGO_CXXFLAGS", "CGO_FFLAGS", "CGO_LDFLAGS",
    "CPPFLAGS", "CFLAGS", "CXXFLAGS", "LDFLAGS", "CPATH", "LIBRARY_PATH", "ZERO_AR_DATE",
    "SDKROOT", "MACOSX_DEPLOYMENT_TARGET", "IPHONEOS_DEPLOYMENT_TARGET", "VELUNE_RELAYKIT_CC",
)

MACOS_NATIVE_MBX_ENV = {
    "MBX_AR_DETERMINISM", "MBX_BLAZE", "MBX_BUILD_SCRIPT_EXECUTION", "MBX_CC",
    "MBX_CC_STORE_PATH_SPECIFIC", "MBX_EAGER_INCREMENTAL", "MBX_INCREMENTAL",
    "MBX_LEARNED_INCREMENTAL", "MBX_SEED_INCREMENTAL", "MBX_SHARE_OUT_DIR", "MBX_SHARE_WORKSPACE_ROOT",
    "MBX_CACHE_DIR", "MBX_TARGET_ROOT", "MBX_SHARED_INCREMENTAL", "MBX_SHARED_INCREMENTAL_ANY_PATH",
    "MBX_WRAP_EXISTING_WRAPPER",
}
MACOS_NATIVE_IGNORED_ENV = {
    "CARGO_BUILD_JOBS", "CARGO_TERM_COLOR", "CARGO_TERM_VERBOSE", "GOBIN", "RUST_LOG", "RUST_BACKTRACE",
}
MACOS_NATIVE_UNSAFE_PREFIXES = ("DYLD_", "CARGO_SOURCE_", "CARGO_REGISTRIES_")
MACOS_NATIVE_UNSAFE_ENV = {"GOFLAGS"}


def normalized_build_path(root, environment):
    result = []
    admission = (root / "scripts/admission-bin").resolve()
    for original in environment.get("PATH", "").split(os.pathsep):
        if not original:
            return None
        path = Path(original)
        if not path.is_absolute():
            return None
        try:
            if path.resolve() == admission:
                result.append("<velune-admission-bin>")
                continue
        except OSError:
            return None
        result.append(str(path))
    return os.pathsep.join(result)


def macos_native_environment_problem(environment):
    unsafe_exact = next((name for name in MACOS_NATIVE_UNSAFE_ENV if environment.get(name)), None)
    if unsafe_exact:
        return f"{unsafe_exact} 会改写到缓存指纹无法核验的外部输入"
    if any(value for name, value in environment.items() if name.startswith(MACOS_NATIVE_UNSAFE_PREFIXES)):
        name = next(name for name, value in environment.items()
                    if value and name.startswith(MACOS_NATIVE_UNSAFE_PREFIXES))
        return f"{name} 会改写到缓存指纹无法核验的外部输入"
    return None


def macos_native_output_environment(profile, environment):
    names = set(MACOS_NATIVE_ENV)
    profile_prefix = f"CARGO_PROFILE_{profile.upper()}_"
    for name in environment:
        if name in MACOS_NATIVE_MBX_ENV or name.startswith("MBX_LINKER_"):
            names.add(name)
        elif name.startswith((profile_prefix, "CARGO_UNSTABLE_", "CC_", "CXX_")):
            names.add(name)
        elif name.startswith("CARGO_TARGET_") and name.endswith(("_LINKER", "_AR", "_RUSTFLAGS")):
            names.add(name)
    return {name: environment[name] for name in sorted(names) if environment.get(name)}


def macos_native_snapshot(root, profile, purpose="development", environment=None):
    environment = os.environ if environment is None else environment
    snapshot = native_source_snapshot(root, "macos", profile, environment=environment)
    snapshot = {key: value for key, value in snapshot.items()
                if not key.startswith("env:") and key != "rust-toolchain.toml"
                and key != ".cargo" and not key.startswith(".cargo/")}
    remote = environment.get("VELUNE_APPLE_REMOTE_BUILD") == "1" and environment.get("VELUNE_APPLE_REMOTE_IDENTITY")
    for relative in MACOS_NATIVE_EXTRA_FILES + (MACOS_REMOTE_EXTRA_FILES if remote else ()):
        add_file_snapshot(snapshot, root, relative)
    for extra_dir in MACOS_NATIVE_EXTRA_DIRS:
        directory = root / extra_dir
        if not directory.is_dir():
            snapshot[extra_dir] = ["missing"]
            continue
        for current, folders, files in os.walk(directory, followlinks=False):
            base = Path(current)
            links = [name for name in folders if (base / name).is_symlink()]
            folders[:] = [name for name in folders if name not in links]
            for name in files + links:
                add_file_snapshot(snapshot, root, (base / name).relative_to(root).as_posix())
    for name, value in macos_native_output_environment(profile, environment).items():
        snapshot["env:" + name] = hashlib.sha256(value.encode()).hexdigest()
    snapshot["macos-native-config"] = {
        "schema": 1,
        "profile": profile,
        "purpose": purpose,
        "cargo": ["build", "--locked", "--profile", profile,
                  "-p", "velune-bindings", "--lib", "-p", "velune-mcp", "--bin", "velune",
                  "--features", "velune-mcp/stdio"],
        "artifacts": ["libvelune_bindings.dylib", "velune", "swift-bindings"],
    }
    if remote:
        snapshot["macos-native-config"]["apple_remote_toolchain"] = remote
    return snapshot

def managed_snapshot(root, platform, profile, *, native_only):
    if native_only:
        return native_source_snapshot(root, platform, profile)
    return source_snapshot(root, platform)
