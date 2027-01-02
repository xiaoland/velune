#!/usr/bin/env python3
"""Select Linux Apple toolchains, fetch compiler outputs and optionally link on Mac."""
import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from apple_link_inputs import replay
from build_files import copy
from build_inputs import content_snapshot_identity, macos_native_snapshot
from remote_apple_worker import APPLE_START_FREE_BYTES, ZIG_HASH, ZIG_VERSION, artifact_path, rust_channel
from remote_build import (
    ROOT,
    SSH,
    RemoteError,
    configured_hosts,
    prepared_source,
    reachable_host,
    supervised,
    worker,
    worktree_key,
)

ENABLE = "VELUNE_APPLE_REMOTE_BUILD"
HOST = "VELUNE_APPLE_REMOTE_HOST"
IDENTITY = "VELUNE_APPLE_REMOTE_IDENTITY"
VERIFIED = "VELUNE_APPLE_REMOTE_VERIFIED"  # identity checked before admission by this same build


def toolchain_identity(root, host):
    channel = rust_channel(root)
    command = (f'"$HOME/.cargo/bin/rustup" run {shlex.quote(channel)} rustc -vV && '
               f'"$HOME/velune-remote/go/bin/go" version')
    result = subprocess.run([*SSH, host, command], text=True, capture_output=True, timeout=60)
    if result.returncode:
        raise RemoteError(f"无法核验 {host} 的 Apple 交叉工具链：{result.stderr.strip()}")
    return json.dumps({"host": host, "rust_go": result.stdout, "zig": ZIG_VERSION, "zig_sha256": ZIG_HASH},
                      sort_keys=True, ensure_ascii=True)


def prepare_environment(root, profile, purpose, environment):
    environment.pop(HOST, None)
    environment.pop(IDENTITY, None)
    if environment.get(ENABLE) != "1" or (profile, purpose) != ("dev", "development"):
        return
    if verified := environment.get(VERIFIED):
        environment[HOST], environment[IDENTITY] = json.loads(verified)["host"], verified
        return
    if not configured_hosts(root):
        raise RemoteError("显式启用 Apple 远端构建需要配置远端主机")
    host = reachable_host(root, APPLE_START_FREE_BYTES)
    environment[HOST] = host
    environment[IDENTITY] = toolchain_identity(root, host)


def prefer_remote(gated):
    """Agents compile Rust remotely unless told otherwise: keeping this Mac out of swap outranks build time."""
    if gated and ENABLE not in os.environ and configured_hosts():
        os.environ[ENABLE] = "1"


def fetch_directory(root, host, target):
    return root / "build-output/apple-native" / worktree_key(root, host) / target


def prefetch_receipt(directory):
    return directory.with_name(directory.name + ".prefetched")


def native_identity(root, environment):
    return content_snapshot_identity(macos_native_snapshot(root, "dev", "development", environment))


def prefetch(root=ROOT):
    """Finish remote queueing, compilation and transfer before asking this Mac for memory."""
    environment = dict(os.environ)
    prepare_environment(root, "dev", "development", environment)
    host = environment.get(HOST)
    if not host:
        return
    os.environ["VELUNE_REMOTE_BUILD_HOST"] = host
    os.environ[VERIFIED] = environment[IDENTITY]
    with tempfile.TemporaryDirectory() as temporary:
        plan = Path(temporary) / "plan.json"
        subprocess.run([sys.executable, "-B", str(root / "scripts/macos_native_cache.py"), "prepare", "--profile", "dev",
                        "--purpose", "development", "--plan-out", str(plan)],
                       cwd=root, env=environment, check=True, stdout=subprocess.DEVNULL)
        if json.loads(plan.read_text()).get("status") == "hit":
            return
    directory = fetch_directory(root, host, "aarch64-apple-darwin")
    receipt = prefetch_receipt(directory)
    before = native_identity(root, environment)
    fetch(root, host, "aarch64-apple-darwin", directory, environment)
    if native_identity(root, environment) == before:
        receipt.write_text(before)


def prefetched(root, directory, environment):
    receipt = prefetch_receipt(directory)
    return receipt.is_file() and receipt.read_text() == native_identity(root, environment)


def fetch(root, host, target, destination, environment, profile="dev"):
    destination = destination.absolute()
    allowed = (root / "build-output/apple-native", root / ".work")
    if (destination.resolve() != destination or
            not any(base in destination.parents for base in allowed)):
        raise RemoteError("Apple 产物回传需要工作树内的专用目录")
    destination.mkdir(parents=True, exist_ok=True)
    marker = destination / ".velune-apple-fetch"
    if not marker.exists() and any(destination.iterdir()):
        raise RemoteError(f"回传目录已有其他文件：{destination}")
    marker.touch()
    prefetch_receipt(destination).unlink(missing_ok=True)
    before = shutil.disk_usage(destination).free
    before_directory = int(subprocess.check_output(["du", "-sk", destination], text=True).split()[0]) * 1024
    # Ship the driver and its worker together even when building an older source checkout.
    tools = [Path(__file__).with_name(name) for name in (
        "remote_apple_worker.py", "apple_link_inputs.py", "apple_cross_cc.py", "remote_build_worker.py", "build_tree.py"
    )] if root != ROOT else []
    with prepared_source(root, host, root, environment, tools=tools) as key:
        if worker(host, "apple", key, root.name, target, profile):
            raise RemoteError(f"{host} Apple 交叉编译失败：{target}")
        path = f"velune-remote/worktrees/{key}/target/{artifact_path(target, profile)}"
        # The existing Linux mirror lock prevents prune or another producer while rsync reads.
        # Only the dedicated destination may be changed by --delete.
        command = ["rsync", "-rczpt", "--delete", "--exclude=/.velune-apple-fetch", "--exclude=/local-metrics.json",
                   "--stats", "-e", shlex.join(SSH), "--rsync-path",
                   f"flock velune-remote/locks/{key}.lock rsync", f"{host}:{path}/", f"{destination}/"]
        start = time.monotonic()
        with tempfile.TemporaryFile(dir=destination.parent) as log:
            code = supervised(command, output=log)
            log.seek(0)
            stats = log.read().decode(errors="replace")
        print(stats, end="", flush=True)
        if code:
            raise RemoteError(f"{host} Apple 编译产物回传失败：{target}")
        received = re.search(r"received ([0-9,]+) bytes", stats)
        metrics = json.loads((destination / "metrics.json").read_text())
        metrics.update(transfer_seconds=time.monotonic() - start,
                       local_disk_delta_bytes=before - shutil.disk_usage(destination).free,
                       local_directory_delta_bytes=int(subprocess.check_output(["du", "-sk", destination], text=True).split()[0]) * 1024 - before_directory,
                       received_bytes=int(received.group(1).replace(",", "")) if received else None)
        (destination / "local-metrics.json").write_text(json.dumps(metrics, indent=2))
        print(json.dumps(metrics), flush=True)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("select", "macos", "ios", "fetch"))
    parser.add_argument("--target", default="aarch64-apple-darwin")
    parser.add_argument("--destination", type=Path)
    parser.add_argument("--host")
    parser.add_argument("--profile", choices=("dev", "release"), default="dev")
    args = parser.parse_args()
    if args.profile != "dev" and (args.operation != "fetch" or not args.destination):
        parser.error("release 需要 fetch 和独立的 --destination")
    environment = dict(os.environ)
    if args.operation == "select":
        prepare_environment(ROOT, "dev", "development", environment)
        print(environment.get(HOST, ""))
        return
    if args.operation in ("macos", "ios") and environment.get(ENABLE) != "1":
        raise RemoteError(f"需要显式设置 {ENABLE}=1")
    host = args.host or environment.get(HOST) or reachable_host(ROOT, APPLE_START_FREE_BYTES)
    if not host or host not in configured_hosts(ROOT):
        raise RemoteError("未配置可用的 Apple 远端构建主机")
    target = args.target
    artifact_path(target)
    if args.operation == "macos" and target != "aarch64-apple-darwin":
        parser.error("macos 需要 aarch64-apple-darwin")
    if args.operation == "ios" and target not in ("aarch64-apple-ios", "aarch64-apple-ios-sim"):
        parser.error("ios 需要真机或模拟器 Rust target")
    directory = args.destination or fetch_directory(ROOT, host, target)
    if args.operation == "macos" and prefetched(ROOT, directory, environment):
        print("沿用准入前已回传的远端产物", flush=True)
    else:
        expected = environment.get(IDENTITY)
        if expected and toolchain_identity(ROOT, host) != expected:
            raise RemoteError("Apple 远端工具链已变化，请重新开始构建")
        fetch(ROOT, host, target, directory, environment, args.profile)
    directory = directory.absolute()
    if args.operation == "macos":
        sdk = Path(subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip())
        start = time.monotonic()
        replay(directory, "bindings", ROOT / "build-output/apple-native/linked/libvelune_bindings.dylib", sdk)
        replay(directory, "helper", ROOT / "build-output/apple-native/linked/velune", sdk)
        print(f"Mac 链接耗时：{time.monotonic() - start:.3f}s", flush=True)
        copy(directory / "rust-licenses.txt", ROOT / "build-output/build-state/licenses/macos-dev/rust-licenses.txt")
    elif args.operation == "ios":
        output = ROOT / "build-output/cross-rust" / target / "debug/libvelune_bindings.a"
        output.parent.mkdir(parents=True, exist_ok=True)
        copy(directory / output.name, output)
        copy(directory / "rust-licenses.txt", ROOT / "build-output/ios-generated/rust-licenses.txt")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"远端 Apple 构建：{error}")
