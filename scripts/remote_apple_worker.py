#!/usr/bin/env python3
"""SDK-free Apple cross compiler. Invoked inside the existing Linux build slot."""
import hashlib
import json
import os
import platform
import resource
import shutil
import signal
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

from build_inputs import MOBILE_BINDINGS
from remote_build_worker import low_free

ZIG_VERSION = "0.15.2"
ZIG_HASH = "02aa270f183da276e5b5920b1dac44a63f1a49e55050ebde3aecc9eb82f93239"
TARGETS = {
    "aarch64-apple-darwin": ("aarch64-macos.15.0-none", "MacOSX.sdk", "MACOSX_DEPLOYMENT_TARGET", "15.0"),
    "aarch64-apple-ios": ("aarch64-ios.18.0-none", "iPhoneOS.platform", "IPHONEOS_DEPLOYMENT_TARGET", "18.0"),
    "aarch64-apple-ios-sim": ("aarch64-ios.18.0-simulator", "iPhoneSimulator.platform", "IPHONEOS_DEPLOYMENT_TARGET", "18.0"),
}


# A cold Apple compile can consume about 11 GiB, so start with at least 20 GiB.
APPLE_START_FREE_BYTES = 20 * 1024 ** 3


def check_start_space(root):
    if shutil.disk_usage(root).free < APPLE_START_FREE_BYTES:
        raise RuntimeError("远端 Apple 作业启动需要至少 20 GiB 可用空间，请等待空间恢复")


def check_space(root):
    floor = low_free(root)
    if shutil.disk_usage(root).free < floor:
        raise RuntimeError(f"远端 Apple 作业可用空间低于 {floor / 1024 ** 3:g} GiB，停止编译")


def peak_memory():
    for line in Path("/proc/self/cgroup").read_text().splitlines():
        if line.startswith("0::") and line.endswith(".scope"):
            peak = Path("/sys/fs/cgroup") / line[3:].lstrip("/") / "memory.peak"
            if peak.is_file():
                return {"remote_peak_memory_bytes": int(peak.read_text()), "remote_peak_memory_kind": "cgroup"}
    return {"remote_peak_memory_bytes": resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss * 1024,
            "remote_peak_memory_kind": "largest_child_rss"}


def run(args, *, disk_root=None, **kwargs):
    if disk_root is None:
        subprocess.run(args, check=True, **kwargs)
        return
    check_space(disk_root)
    with subprocess.Popen(args, start_new_session=True, **kwargs) as child:
        try:
            while child.poll() is None:
                check_space(disk_root)
                try:
                    child.wait(timeout=0.5)
                except subprocess.TimeoutExpired:
                    continue
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, args)
        finally:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGTERM)
                try:
                    child.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()


def output(args):
    return subprocess.check_output(args, text=True).strip()


def artifact_path(target, profile="dev"):
    if target not in TARGETS:
        raise ValueError(f"不支持的 Apple target：{target}")
    directory = {"release": "release", "dev": "debug"}[profile]
    return Path(target) / directory / "deps/velune-apple-link"


def rust_channel(source):
    # rustup reads the authoritative file in the source mirror for the build.
    import re
    return re.search(r'^channel\s*=\s*"([^"]+)"', (source / "rust-toolchain.toml").read_text(), re.M).group(1)


def ensure_rust_target(root, channel, target):
    sysroot = Path(output(["rustup", "run", channel, "rustc", "--print", "sysroot"]))
    target_directory = sysroot / "lib/rustlib" / target
    installed = output(["rustup", "target", "list", "--toolchain", channel, "--installed"]).splitlines()
    if target in installed and not target_directory.exists():
        # A missing target and its missing file manifest leave rustup with a stale
        # registration. Supply the empty inventory of this absent component so
        # rustup can remove its own registration and reinstall the official archive.
        manifest = target_directory.parent / f"manifest-rust-std-{target}"
        created = not manifest.exists()
        if created:
            with manifest.open("x"):
                pass
        try:
            run(["rustup", "target", "remove", "--toolchain", channel, target], disk_root=root)
        finally:
            if created and manifest.is_file() and manifest.stat().st_size == 0:
                manifest.unlink()
    run(["rustup", "target", "add", "--toolchain", channel, target], disk_root=root)
    if not any((target_directory / "lib").glob("libstd-*.rlib")):
        raise RuntimeError(f"远端 Rust target 缺少标准库：{target_directory}")
    return str(sysroot)


def ensure_zig(root):
    if platform.machine() != "x86_64":
        raise ValueError("Apple 交叉编译目前仅配置了 x86_64 Linux 的 Zig")
    name = f"zig-x86_64-linux-{ZIG_VERSION}"
    directory = root / "apple-tools"
    directory.mkdir(exist_ok=True)
    installed = directory / name
    if (installed / "zig").is_file():
        if output([installed / "zig", "version"]) != ZIG_VERSION:
            raise ValueError("远端 Zig 版本不符")
        return installed / "zig"
    archive = directory / (name + ".tar.xz")
    if not archive.is_file():
        partial = archive.with_suffix(".partial")
        with urllib.request.urlopen(f"https://ziglang.org/download/{ZIG_VERSION}/{name}.tar.xz", timeout=60) as response, partial.open("wb") as archive_output:
            shutil.copyfileobj(response, archive_output)
        partial.replace(archive)
    with archive.open("rb") as source:
        digest = hashlib.sha256()
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    if digest.hexdigest() != ZIG_HASH:
        archive.unlink()
        raise ValueError("Zig 官方归档 SHA-256 校验失败")
    staging = directory / (name + ".unpacking")
    if staging.exists():
        shutil.rmtree(staging)
    staging.mkdir()
    try:
        run(["tar", "-xJf", archive, "-C", staging], disk_root=root)
        (staging / name).rename(installed)
    finally:
        shutil.rmtree(staging)
    archive.unlink()
    return installed / "zig"


def clean_inputs(directory):
    wanted = {"bindings.json", "helper.json", "rust-licenses.txt", "metrics.json"}
    for name in ("bindings.json", "helper.json"):
        manifest = directory / name
        wanted.update(json.loads(manifest.read_text())["files"])
    for path in sorted(directory.rglob("*"), reverse=True):
        if path.is_file() and path.relative_to(directory).as_posix() not in wanted:
            path.unlink()
        elif path.is_dir() and not any(path.iterdir()):
            path.rmdir()


def main(root, target, profile="dev"):
    check_start_space(root)
    source = Path.cwd()
    target_dir = Path(os.environ["CARGO_TARGET_DIR"])
    directory = target_dir / artifact_path(target, profile)
    directory.mkdir(parents=True, exist_ok=True)
    initial_free = shutil.disk_usage(root).free
    initial_target = int(output(["du", "-sk", target_dir]).split()[0]) * 1024
    setup_started = time.monotonic()
    check_space(root)
    tools = root / "apple-tools"
    zig = ensure_zig(root)
    zig_target, sdk_name, deployment, version = TARGETS[target]
    sdk = tools / "empty-sdk" / sdk_name
    sdk.mkdir(parents=True, exist_ok=True)
    wrappers = directory.parent / "velune-apple-wrappers"
    wrappers.mkdir(exist_ok=True)
    for name in ("zigar", "zigranlib"):
        wrapper = wrappers / name
        # Preserve mtimes so unchanged compiler wrappers do not invalidate build scripts.
        code = (source / "scripts/apple_cross_cc.py").read_bytes()
        if not wrapper.is_file() or wrapper.read_bytes() != code:
            wrapper.write_bytes(code)
            wrapper.chmod(0o755)
    channel = rust_channel(source)
    sysroot = ensure_rust_target(root, channel, target)
    cc = str(source / "scripts/apple_cross_cc.py")
    suffix = target.replace("-", "_")
    cargo_prefix = "CARGO_TARGET_" + suffix.upper()
    flags = ["-C", "split-debuginfo=off", "--remap-path-prefix", f"{source}=/^velune"]
    environment = {**os.environ, "VELUNE_APPLE_ZIG": str(zig), "VELUNE_APPLE_ZIG_TARGET": zig_target,
                   "ZIG_GLOBAL_CACHE_DIR": str(root / "apple-tools/zig-cache"), "SDKROOT": str(sdk),
                   deployment: version, f"CC_{suffix}": cc, f"AR_{suffix}": str(wrappers / "zigar"),
                   f"RANLIB_{suffix}": str(wrappers / "zigranlib"), "VELUNE_APPLE_RUST_SYSROOT": sysroot,
                   "VELUNE_APPLE_LINK_INPUTS": str(directory), "VELUNE_REMOTE_APPLE_BUILD": "1"}
    command = ["cargo", "build", "--locked", "--target", target, "--profile", profile]
    start = time.monotonic()
    setup_seconds = start - setup_started
    if target == "aarch64-apple-darwin":
        environment.update({"VELUNE_RELAYKIT_CC": cc,
                            cargo_prefix + "_LINKER": str(source / "scripts/apple_link_inputs.py")})
        # If the compiler cache was pruned, Cargo's deferred markers cannot stand in for inputs.
        if not all((directory / name).is_file() for name in ("bindings.json", "helper.json")):
            for name in ("libvelune_bindings.dylib", "velune"):
                (directory.parent.parent / name).unlink(missing_ok=True)
            for pattern in ("libvelune_bindings*.dylib", "velune-*"):
                for path in directory.parent.glob(pattern):
                    if path.is_file() and path.stat().st_size == 36 and path.read_bytes() == b"Velune deferred Apple linker output\n":
                        path.unlink()
        environment[cargo_prefix + "_RUSTFLAGS"] = " ".join(flags)
        run([*command, "-p", "velune-bindings", "--lib", "-p", "velune-mcp", "--bin", "velune",
             "--features", "velune-mcp/stdio"], env=environment, disk_root=root)
        features = "local-runtime,remote"
        clean_inputs(directory)
    else:
        # Mirror the Xcode phase's mobile features exactly: no desktop runtime / Go bridge.
        environment[cargo_prefix + "_RUSTFLAGS"] = " ".join(flags)
        features = next(features for (platform, _), (rust_target, features) in MOBILE_BINDINGS.items()
                        if platform == "ios" and rust_target == target)
        run(["cargo", "rustc", *command[2:], "-p", "velune-bindings", "--lib", "--no-default-features",
             "--features", features, "--crate-type", "staticlib"], env=environment, disk_root=root)
        artifact = directory.parent.parent / "libvelune_bindings.a"
        destination = directory / artifact.name
        destination.unlink(missing_ok=True)
        os.link(artifact, destination)
    compile_seconds = time.monotonic() - start
    start = time.monotonic()
    run([sys.executable, "-I", "scripts/android-licenses.py", features, directory / "rust-licenses.txt", target], env=environment, disk_root=root)
    metrics = {**peak_memory(), "target": target, "compile_seconds": compile_seconds, "setup_seconds": setup_seconds,
               "license_seconds": time.monotonic() - start,
               "remote_disk_delta_bytes": initial_free - shutil.disk_usage(root).free,
               "remote_target_delta_bytes": int(output(["du", "-sk", target_dir]).split()[0]) * 1024 - initial_target}
    (directory / "metrics.json").write_text(json.dumps(metrics, indent=2))
    print(json.dumps(metrics), flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:])
