#!/usr/bin/env python3
"""Shared source, SSH transport and lifecycle for remote builds."""

import argparse
import contextlib
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import socket
import stat
import subprocess
import sys
from pathlib import Path

from build_lock import FileLock
from build_source import ignored_source_path, source_provenance, source_tree_digest

ROOT = Path(__file__).resolve().parents[1]
SETTING = "VELUNE_REMOTE_BUILD_HOST"
WORKER = Path(__file__).with_name("remote_build_worker.py")
CALLER = os.getppid()
SSH = ["ssh", "-T", "-a", "-x", "-o", "ClearAllForwardings=yes", "-o", "BatchMode=yes", "-o", "ConnectTimeout=6",
       "-o", "ConnectionAttempts=1", # sshd on a busy shared host can stall for more than 10 s; allow about a minute.
       "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4",
       # Own multiplexing socket: a shared user master can hit sshd MaxSessions and refuse new sessions.
       "-o", "ControlMaster=auto", "-o", "ControlPath=~/.ssh/velune-%C", "-o", "ControlPersist=600"]
SIGNING_NAMES = (
    "ANDROID_RELEASE_KEYSTORE_PATH", "ANDROID_RELEASE_STORE_PASSWORD",
    "ANDROID_RELEASE_KEY_ALIAS", "ANDROID_RELEASE_KEY_PASSWORD",
)


class RemoteError(ValueError):
    pass


class HostUnreachable(RemoteError):
    pass


class HostFull(RemoteError):
    pass


def common_dir(root):
    if not root.is_dir():
        return None
    result = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd=root, capture_output=True, text=True,
    )
    return Path(result.stdout.strip()) if result.returncode == 0 else None


def local_setting(name, root=ROOT, environment=None):
    """Environment first, then this worktree's .svc.env.local, then the primary checkout's."""
    environment = os.environ if environment is None else environment
    if name in environment:
        return environment[name].strip()
    common = common_dir(root) if (root / ".git").exists() else None
    primary = common.parent if common else root
    value = ""
    for checkout in dict.fromkeys((primary, root)):
        settings = checkout / ".svc.env.local"
        if settings.is_symlink():
            continue
        try:
            lines = settings.read_text().splitlines()
        except FileNotFoundError:
            continue
        for line in lines:
            key, separator, setting = line.partition("=")
            if separator and key.strip() == name:
                value = setting.strip()
    return value


def configured_hosts(root=ROOT):
    value = local_setting(SETTING, root)
    if value in ("", "local"):
        return ()
    hosts = tuple(dict.fromkeys(alias.strip() for alias in value.split(",")))
    if any(alias == "local" or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", alias) for alias in hosts):
        raise RemoteError(f"{SETTING} 需要逗号分隔的 SSH 别名，需要在 macOS 上运行时设为 local。")
    return hosts


def worktree_key(path, host):
    identity = f"{socket.gethostname()}\0{path.resolve()}\0{host}"
    return hashlib.sha256(identity.encode()).hexdigest()[:32]


def local_lock(root, key):
    common = common_dir(root) or common_dir(ROOT)
    directory = common if common is not None else root / "build-output/build-state"
    # Older Android clients use this same per-worktree lock.
    return FileLock(directory / "android-remote-locks" / f"{key}.lock")


def transport_environment():
    return {name: value for name, value in os.environ.items()
            if name not in SIGNING_NAMES and name != "VELUNE_DAILY_ANDROID_SIGNING_DIR"}


def check_connection(host, required_free=0):
    """Return whether the reachable host's build lock is already held."""
    probe = ('umask 077; root="$HOME/velune-remote"; mkdir -p "$root" || exit; '
             f'''[ "$(df -Pk "$root" | awk 'NR == 2 {{ print $4 }}')" -ge {required_free // 1024} ] || exit 76; '''
             'flock -n -E 75 "$root/build.lock" true')
    try:
        result = subprocess.run([*SSH, host, probe], timeout=8, env=transport_environment())
    except subprocess.TimeoutExpired:
        raise HostUnreachable(f"连接远端构建主机 {host} 超时。") from None
    if result.returncode == 255:
        raise HostUnreachable(f"无法连接远端构建主机 {host}。")
    if result.returncode == 76:
        raise HostFull(f"远端构建主机 {host} 可用空间不足 {required_free / 1024 ** 3:g} GiB。")
    if result.returncode not in (0, 75):
        raise RemoteError(f"无法检查 {host} 的远端构建锁（退出码 {result.returncode}）。")
    return result.returncode == 75


def reachable_host(root=ROOT, required_free=0):
    """The remote host for a build that has not started yet; None when no pool is configured.

    Prefer the first idle host, or queue on the first reachable host when all are busy.
    An outage stops the build: the Mac has no memory to spare for Rust or Gradle.
    """
    hosts = configured_hosts(root)
    queued = full = None
    short_on_space = []
    for host in hosts:
        try:
            if not check_connection(host, required_free):
                return host
        except HostFull as error:
            print(error, file=sys.stderr)
            short_on_space.append(host)
            full = error
            continue
        except HostUnreachable:
            print(f"远端构建主机 {host} 不可达。", file=sys.stderr)
            continue
        queued = queued or host
    if queued:
        return queued
    # Source preparation cannot reclaim space until a host has been selected.
    for host in short_on_space:
        try:
            print(f"远端主机 {host} 尝试回收闲置编译缓存", file=sys.stderr)
            if code := worker(host, "reserve", "0" * 32, required_free):
                raise RemoteError(f"回收失败（退出码 {code}）")
            if not check_connection(host, required_free):
                return host
            queued = queued or host
        except (RemoteError, OSError, subprocess.SubprocessError) as error:
            print(f"{host} · {error}", file=sys.stderr)
    if queued:
        return queued
    if full:
        raise HostFull(f'尝试回收后仍无满足 {required_free / 1024 ** 3:g} GiB 空间要求的可用主机。') from full
    if hosts:
        raise HostUnreachable("所有远端构建主机均不可达，构建未开始，也没有改在本机运行。请等主机恢复后重试。")
    return None


def source_files(root, environment):
    root = root.resolve()
    optional_secrets = [Path(environment[name]).expanduser().resolve() for name in (
        "ANDROID_RELEASE_KEYSTORE_PATH", "VELUNE_DAILY_ANDROID_SIGNING_DIR"
    ) if environment.get(name)]
    paths = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"], cwd=root,
    ).split(b"\0")
    for name in sorted(set(paths) - {b""}):
        relative = Path(os.fsdecode(name))
        source = root / relative
        if (ignored_source_path(relative.as_posix()) or
                any(p in {".git", ".work", ".env", "node_modules", ".ssh", ".aws", ".netrc", ".npmrc"} for p in relative.parts)
                or any(p.startswith(".env.") for p in relative.parts)
                or relative.name.lower() in {"android-release.json", "local.properties", "source-archive.json"}
                or relative.suffix.lower() in {".p12", ".pfx", ".jks", ".keystore", ".der", ".pem", ".crt", ".cer"}
                or any(source.is_relative_to(secret) for secret in optional_secrets)):
            continue
        if source.resolve() != source:
            raise RemoteError(f"远端源码只同步工作树中的普通文件：{relative}")
        if source.is_file():
            yield relative, source


def reuse_cached_file(source, target, cached):
    current = source.stat()
    if current.st_size != cached.st_size:
        return False
    with source.open("rb") as original, target.open("rb") as existing:
        while block := original.read(128 * 1024):
            if existing.read(len(block)) != block:
                return False
        if existing.read(1):
            return False
    if stat.S_IMODE(current.st_mode) != stat.S_IMODE(cached.st_mode):
        shutil.copymode(source, target)
    return True


def stage_source(root, staging, environment, *, tools=()):
    # The allowlist is rebuilt even for a clean checkout: signing paths can
    # change without any Git changes. Never mutate a link to a working file.
    files = dict(source_files(root, environment))
    for tool in tools:
        files[Path("scripts") / tool.name] = tool
    folders = {parent for path in files for parent in path.parents}
    archive = Path("SOURCE-ARCHIVE.json")

    def reconcile(directory, parent):
        for path in directory.iterdir():
            relative = parent / path.name
            info = path.lstat()
            if stat.S_ISDIR(info.st_mode):
                if relative in folders:
                    reconcile(path, relative)
                else:
                    shutil.rmtree(path)
                continue
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                path.unlink()
            elif relative == archive:
                continue
            elif relative in files and reuse_cached_file(files[relative], path, info):
                del files[relative]
            else:
                path.unlink()

    reconcile(staging, Path())
    # Finish removals first, including file/directory swaps and case-only renames.
    for relative, source in files.items():
        target = staging / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        # The lock spans staging and upload. An interrupted copy is compared
        # again before any later upload. Never link edits into a staged build.
        shutil.copy(source, target)

    metadata = {**source_provenance(root), "source_tree_sha256": source_tree_digest(staging)}
    encoded = json.dumps(metadata).encode()
    manifest = staging / archive
    if not manifest.exists() or manifest.read_bytes() != encoded:
        manifest.write_bytes(encoded)


def push_source(host, key, staging):
    keep = ["build-output", "app/android/.gradle", "app/android/.kotlin", "app/android/build",
            "app/android/app/build", "app/android/bindings/build"]
    # Do not transfer directory mtimes: Cargo watches them as build inputs.
    command = ["rsync", "-rcp", "--delete", "-e", shlex.join(SSH), "--rsync-path",
               f"flock velune-remote/locks/{key}.lock rsync"]
    command += [f"--exclude=/{path}" for path in keep]
    command += [f"{staging}/", f"{host}:velune-remote/worktrees/{key}/source/"]
    if supervised(command):
        raise RemoteError(f"向 {host} 同步源码失败，请重试。")


def supervised(command, *, output=None, keep_stdin=False):
    """Keep the SSH input pipe open only for the lifetime of this caller."""
    if os.getppid() != CALLER:
        raise SystemExit(128 + signal.SIGTERM)
    interrupted = None

    def mark(signum, _frame):
        nonlocal interrupted
        interrupted = signum

    previous = {sig: signal.signal(sig, mark) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        with subprocess.Popen(
            command, stdout=output, stdin=subprocess.PIPE if keep_stdin else subprocess.DEVNULL,
            start_new_session=True, env=transport_environment(),
        ) as child:
            while interrupted is None and os.getppid() == CALLER:
                try:
                    code = child.wait(timeout=0.2)
                except subprocess.TimeoutExpired:
                    continue
                return code if code >= 0 else 128 - code
            if child.stdin is not None:
                child.stdin.close()
                with contextlib.suppress(subprocess.TimeoutExpired):
                    child.wait(timeout=4)
            if child.poll() is None:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(child.pid, signal.SIGKILL)
                child.wait()
            raise SystemExit(128 + (interrupted or signal.SIGTERM))
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)


def worker(host, operation, key, *args, output=None):
    prefix = ["nice", "-n", "10"] if operation in ("prepare", "reserve", "prune-preview", "prune") else []
    # Send the same standalone tree verifier used on Mac; no remote install.
    tree = WORKER.with_name("build_tree.py").read_text()
    code = ("import sys, types\n"
            "sys.modules['build_tree'] = types.ModuleType('build_tree')\n"
            f"exec({tree!r}, sys.modules['build_tree'].__dict__)\n" + WORKER.read_text())
    remote = shlex.join(["exec", *prefix, "python3", "-u", "-c", code, operation, key, *map(str, args)])
    code = supervised([*SSH, host, remote], output=output, keep_stdin=True)
    if code == 255:
        raise RemoteError(f"远端构建主机 {host} 的 SSH 会话中断，请重试。")
    return code


def extra_cache_identities(root=ROOT):
    names = local_setting("VELUNE_REMOTE_CACHE_IDENTITIES", root).split(",")
    return {name.strip() for name in names if re.fullmatch(r"\.[A-Za-z0-9_-]+", name.strip())}


def source_cache(workspace, key):
    # Configured disposable checkouts share their parent checkout’s source staging.
    checkout = workspace.parent if workspace.name in extra_cache_identities(workspace.parent) else workspace
    source = checkout.resolve() / "build-output/remote-source" / key
    if source.resolve() != source:
        raise RemoteError("远端源码暂存目录不能是符号链接")
    return source


@contextlib.contextmanager
def prepared_source(root, host, workspace, environment, *, tools=()):
    key = worktree_key(workspace, host)
    with local_lock(root, key):
        print(f"远端构建主机 · {host} · {workspace.name}", file=sys.stderr)
        source = source_cache(workspace, key)
        source.mkdir(mode=0o700, parents=True, exist_ok=True)
        stage_source(root, source, environment, tools=tools)
        if code := worker(host, "prepare", key, *live_keys(host, root)):
            raise RemoteError(f"准备 {host} 的远端工作树失败（退出码 {code}）。")
        push_source(host, key, source)
        yield key


def each_host(hosts, action):
    errors = []
    for host in hosts:
        try:
            action(host)
        except (OSError, RemoteError, subprocess.SubprocessError) as error:
            errors.append(f"{host} · {error}")
    if errors:
        raise RemoteError("\n".join(errors))


def live_keys(host, root=ROOT):
    """Keys of every existing worktree of this repository on `host`."""
    listing = subprocess.run(["git", "worktree", "list", "--porcelain"], cwd=root,
                             capture_output=True, text=True, check=True).stdout
    paths = [Path(line[9:]) for line in listing.splitlines() if line.startswith("worktree ")]
    live = {worktree_key(path, host) for path in paths if path.is_dir()}
    if live:
        live.update(worktree_key(paths[0] / name, host) for name in extra_cache_identities(root))
    return sorted(live)


def reclaim(workspace, *, apply):
    def remove(host):
        key = worktree_key(workspace, host)
        if apply:
            with local_lock(workspace, key):
                source = source_cache(workspace, key)
                if source.is_dir():
                    shutil.rmtree(source)
                if code := worker(host, "reclaim", key):
                    raise RemoteError(f"回收远端工作树失败（退出码 {code}）。")
        print(f"{'已回收' if apply else '可回收'} {host} 的远端工作树 {key}（Android 和 Cargo）")

    each_host(configured_hosts(workspace), remove)


def main():
    parser = argparse.ArgumentParser(description="管理 Velune 远端工作树")
    parser.add_argument("operation", choices=("reclaim", "prune"))
    parser.add_argument("workspace", type=Path, nargs="?")
    parser.add_argument("--preview", action="store_true", help="只读预览远端 prune")
    args = parser.parse_args()
    if args.operation == "reclaim":
        if args.workspace is None or not args.workspace.is_absolute():
            parser.error("reclaim 需要原工作树的绝对路径")
        reclaim(args.workspace, apply=True)
    else:
        if args.workspace is not None:
            parser.error(f"{args.operation} 无需指定工作树")
        def prune(host):
            print(f"远端主机 {host}", file=sys.stderr)
            if code := worker(host, "prune-preview" if args.preview else "prune", "0" * 32, *live_keys(host)):
                raise RemoteError(f"清理闲置缓存失败（退出码 {code}）。")

        each_host(configured_hosts(), prune)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"远端构建：{error}")
