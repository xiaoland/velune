"""Linux worker loaded by SSH. Channel stdin is a lifetime signal, never build input."""

import contextlib
import ctypes
import fcntl
import math
import os
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from build_tree import CARGO_DIRS, CARGO_LOCKS, cargo_cache_paths, inspect_tree, remove_tree

MAX_AGE = 14 * 86400
KEY = re.compile(r"[0-9a-f]{32}")
stop_requested = False


class Disconnected(Exception):
    pass


def stop(_signum, _frame):
    global stop_requested
    stop_requested = True


def connected(timeout=0):
    if stop_requested or (select.select([0], [], [], timeout)[0] and not os.read(0, 4096)):
        raise Disconnected


@contextlib.contextmanager
def file_lock(path, *, wait=True, queued=None, create=True):
    if path.resolve() != path:
        if wait:
            raise ValueError(f"远端锁路径包含链接：{path}")
        yield False
        return
    if not create and not path.exists():
        yield True
        return
    fd = os.open(path, (os.O_RDWR | os.O_CREAT if create else os.O_RDONLY) | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "rb") as lock:
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if not wait:
                    yield False
                    return
                if queued:
                    queued()
                    queued = None
                connected(0.2)
        opened, current = os.fstat(fd), path.lstat()
        if (opened.st_dev, opened.st_ino) != (current.st_dev, current.st_ino):
            raise ValueError(f"远端锁路径已改变：{path}")
        if not create:
            fcntl.flock(lock, fcntl.LOCK_UN)
        yield True


@contextlib.contextmanager
def build_slot(root, queued):
    # Polling build.lock alone lets a fresh arrival jump ahead of a worker
    # checking its SSH connection. Publish a locked ticket before waiting.
    def report():
        nonlocal queued
        if queued:
            queued()
            queued = None

    with contextlib.ExitStack() as held:
        with file_lock(root / "build-queue.lock"):
            earlier = sorted(root.glob("build-ticket-*"))
            ticket = root / f"build-ticket-{time.monotonic_ns():020d}-{os.getpid()}"
            held.enter_context(file_lock(ticket))
            held.callback(ticket.unlink, missing_ok=True)
        # A cancelled worker can disappear before its own predecessors.
        # A dead worker's ticket is unlocked by the kernel and can be removed.
        # A finished worker removes its own ticket before unlocking it, so a
        # missing ticket means that build is no longer ahead.
        for path in earlier:
            with contextlib.suppress(FileNotFoundError), file_lock(path, queued=report, create=False):
                path.unlink(missing_ok=True)
        with file_lock(root / "build.lock", queued=report):
            yield


def worktree_lock(root, key, **options):
    directory = root / "locks"
    if directory.is_symlink():
        raise ValueError("远端锁路径是链接")
    if options.get("create", True):
        directory.mkdir(parents=True, exist_ok=True)
    return file_lock(directory / f"{key}.lock", **options)


GIB = 1024 ** 3
LOW_FREE = 8 * GIB
APPLE_START_FREE_BYTES = 20 * GIB
# A cold Apple build uses about 11 GiB. Leave room for it before the next admission.
BUILD_HEADROOM = 12 * GIB
RECLAIM_BATCH = 16 * GIB


def configured_bytes(root, name, default):
    try:
        gib = float((root / name).read_text())
        if math.isfinite(gib) and gib >= 0:
            return int(gib * GIB)
    except (OSError, ValueError, OverflowError):
        pass
    return default


def low_free(root):
    return configured_bytes(root, "min-free-gib", LOW_FREE)


def free_bytes(root):
    return shutil.disk_usage(root).free


def cache_paths(workspace, kind):
    for base in (workspace / "target", workspace / "source/build-output/cross-rust",
                 workspace / "source/build-output/build-tools"):
        yield from cargo_cache_paths(base, (kind,))


# Login plumbing owned by this user but unreadable to it. It never works inside a mirror; its children are checked.
LOGIN_PROCESSES = {"systemd", "(sd-pam)", "sshd", "sshd-session"}


def in_use(workspace, proc=Path("/proc")):
    """Fail closed if an owned Linux process still references a mirror."""
    if not proc.is_dir():
        return False  # unit tests on the Mac; the deployed worker uses Linux
    for process in proc.iterdir():
        if not process.name.isdecimal() or int(process.name) == os.getpid():
            continue
        try:
            if process.stat().st_uid != os.getuid():
                continue
            for entry in (process / "cwd", process / "exe", *(process / "fd").iterdir()):
                try:
                    path = Path(os.readlink(entry))
                    if path == workspace or workspace in path.parents:
                        return True
                except FileNotFoundError:
                    continue
            with (process / "maps").open() as maps:
                for line in maps:
                    fields = line.split(None, 5)
                    if len(fields) == 6 and fields[5].startswith(str(workspace) + "/"):
                        return True
        except (FileNotFoundError, ProcessLookupError):
            continue
        except PermissionError:
            try:
                if (process / "comm").read_text().strip() in LOGIN_PROCESSES:
                    continue
            except (FileNotFoundError, ProcessLookupError):
                continue
            return True
    return False


@contextlib.contextmanager
def cargo_cache_lock(path, apply):
    with contextlib.ExitStack() as locks:
        for name in CARGO_LOCKS:
            lock = path.parent / name
            held = locks.enter_context(file_lock(lock, wait=False, create=apply))
            if not held:
                yield False
                return
        yield True


def pressure_target(root, required_free=0):
    headroom = configured_bytes(root, "build-headroom-gib", BUILD_HEADROOM)
    trigger = max(low_free(root), APPLE_START_FREE_BYTES, required_free) + headroom
    if free_bytes(root) >= trigger:
        return 0
    return trigger + configured_bytes(root, "reclaim-batch-gib", RECLAIM_BATCH)


def reclaim_for_build(root, *, keep=None, live=None, routine=False, required_free=0):
    """Run expiry on prepare or explicit prune. Other events only act under pressure."""
    if not routine and not pressure_target(root, required_free):
        return
    # Mirror locks inside prune are non-blocking, even when the caller owns a build slot.
    with file_lock(root / "reclaim.lock"):
        target = pressure_target(root, required_free)
        if routine or target:
            prune(root, keep=keep, live=live, target=target)


def prune(root, *, now=None, max_age=MAX_AGE, keep=None, live=None, apply=True, target=0):
    """Remove confirmed orphan mirrors and idle compiler caches under producer locks."""
    now = time.time() if now is None else now
    if root.resolve() != root or not root.is_dir() or (root / "worktrees").is_symlink():
        print(f"保留远端数据 {root}：目录不存在或链接", file=sys.stderr)
        return
    # Every queued or running job holds its own mirror lock, so a busy host can still reclaim idle mirrors.
    mirrors = []
    for workspace in (root / "worktrees").glob("*"):
        if not KEY.fullmatch(workspace.name) or workspace.is_symlink() or not workspace.is_dir():
            print(f"保留 {workspace}：归属无法确认", file=sys.stderr)
            continue
        with contextlib.suppress(FileNotFoundError):
            mirrors.append((workspace.stat().st_mtime, workspace))
    floor = max(low_free(root), target)
    needed = max(0, floor - free_bytes(root))
    total = 0
    # A nonempty authoritative snapshot is required to declare a mirror orphaned.
    # Do this before individual caches so preview and apply count a mirror only once.
    for modified, workspace in sorted(mirrors):
        if not live or workspace.name in live or workspace.name == keep:
            continue
        try:
            with worktree_lock(root, workspace.name, wait=False, create=apply) as idle:
                if not idle or not workspace.is_dir() or workspace.is_symlink():
                    continue
                if now - workspace.stat().st_mtime < (1800 if needed > 0 else 2 * 86400):
                    continue
                with contextlib.ExitStack() as locks:
                    profiles = {path.parent: path for kind in CARGO_DIRS for path in cache_paths(workspace, kind)}
                    if not all(locks.enter_context(cargo_cache_lock(path, apply)) for path in profiles.values()):
                        continue
                    info = inspect_tree(workspace, identify=apply, kind="mirror")
                    if info.reason or in_use(workspace):
                        print(f"保留镜像 {workspace}：{info.reason or '进程仍在用'}", file=sys.stderr)
                        continue
                    if apply:
                        remove_tree(workspace, info.identity, kind="mirror")
                        needed = max(0, floor - free_bytes(root))
                    else:
                        needed = max(0, needed - info.size)
                    total += info.size
                    mirrors.remove((modified, workspace))
                    print(f"{'已回收' if apply else '可回收'}\t{info.size / GIB:.3f} GiB\t{workspace}\t无主闲置镜像",
                          file=sys.stderr)
        except (OSError, ValueError, RuntimeError) as error:
            print(f"保留镜像 {workspace}：{error}", file=sys.stderr)
    for _, workspace in sorted(mirrors):
        try:
            with worktree_lock(root, workspace.name, wait=False, create=apply) as idle:
                if not idle or workspace.name == keep or not workspace.is_dir() or workspace.is_symlink():
                    continue
                size = trim_test_binaries(workspace, min_age=0 if needed > 0 else 2 * 3600, apply=apply)
        except (OSError, ValueError, RuntimeError) as error:
            print(f"保留 {workspace} 的旧测试程序：{error}", file=sys.stderr)
            continue
        if size:
            needed = max(0, floor - free_bytes(root)) if apply else max(0, needed - size)
            total += size
            print(f"{'已回收' if apply else '可回收'}\t{size / GIB:.3f} GiB\t{workspace}\t被取代的测试程序",
                  file=sys.stderr)
    for kind in CARGO_DIRS:
        for _, workspace in sorted(mirrors):
            with worktree_lock(root, workspace.name, wait=False, create=apply) as idle:
                if not workspace.is_dir() or workspace.is_symlink():
                    continue
                age = now - workspace.stat().st_mtime
                orphan = bool(live) and workspace.name not in live
                reason = ("工作树正在构建、同步或收取产物" if not idle or workspace.name == keep else
                          "近期使用或处于准备与构建之间" if age < min(max_age, 1800 if needed > 0 else 2 * 86400) else
                          "远端空间在预算内且未超过闲置期限" if age < max_age and not orphan and needed <= 0 else "")
                if apply and reason:
                    continue
                for path in cache_paths(workspace, kind):
                    try:
                        if not reason and age < max_age and not orphan and needed <= 0:
                            continue
                        info = inspect_tree(path, identify=apply)
                        size, retained = info.size, reason or info.reason
                        if not retained and in_use(workspace):
                            retained = "进程仍引用镜像或无法确认进程状态"
                        if retained:
                            print(f"保留\t{size / GIB:.3f} GiB\t{path}\t{retained}", file=sys.stderr)
                            continue
                        with cargo_cache_lock(path, apply) as cargo_idle:
                            if not cargo_idle:
                                print(f"保留\t{size / GIB:.3f} GiB\t{path}\tCargo 锁忙", file=sys.stderr)
                                continue
                            if apply:
                                remove_tree(path, info.identity)
                                needed = max(0, floor - free_bytes(root))
                            else:
                                needed = max(0, needed - size)
                        total += size
                        print(f"{'已回收' if apply else '可回收'}\t{size / GIB:.3f} GiB\t{path}\t"
                              "闲置编译缓存（保留镜像、源码与待取回产物）", file=sys.stderr)
                    except (OSError, ValueError, RuntimeError) as error:
                        print(f"保留 {path}：{error}", file=sys.stderr)
    print(f"远端{'已回收' if apply else '可回收'}总量：{total / GIB:.3f} GiB；"
          f"可用 {free_bytes(root) / GIB:.1f} GiB；回收目标 {floor / GIB:.1f} GiB", file=sys.stderr)
    print("保留存活镜像的源码和 APK、项目配置、签名和共享依赖。", file=sys.stderr)


def parse_live(args):
    keys = frozenset(args)
    if not all(KEY.fullmatch(key) for key in keys):
        raise ValueError("无效的存活工作树标识")
    return keys


def trim_incremental(workspace):
    """The caller owns the mirror lock; keep collectable outputs."""
    for cache in cache_paths(workspace, "incremental"):
        info = inspect_tree(cache)
        if not info.reason and not in_use(workspace):
            with cargo_cache_lock(cache, True) as idle:
                if idle:
                    remove_tree(cache, info.identity)


TEST_BINARY = re.compile(r"(.+)-[0-9a-f]{16}")


def trim_test_binaries(workspace, *, min_age, apply=True):
    """Drop superseded test executables; Cargo only relinks one that is needed again.

    Each combination of -p flags unifies features differently and links another full set that Cargo
    never removes. The newest of each name stays. The caller owns the mirror lock. Returns bytes.
    """
    now, freed = time.time(), 0
    for cache in cache_paths(workspace, "deps"):
        if cache.is_symlink() or in_use(workspace):
            continue
        with cargo_cache_lock(cache, apply) as idle:
            if not idle:
                continue
            binaries = {}
            with os.scandir(cache) as entries:
                for entry in entries:
                    name = TEST_BINARY.fullmatch(entry.name)
                    if name and entry.is_file(follow_symlinks=False):
                        info = entry.stat(follow_symlinks=False)
                        # Cargo hard-links shipped binaries next to deps; those are not test output.
                        if info.st_mode & 0o100 and info.st_nlink == 1:
                            binaries.setdefault(name[1], []).append((info.st_mtime, info.st_blocks * 512, entry.path))
            for versions in binaries.values():
                for modified, size, path in sorted(versions)[:-1]:
                    if now - modified >= min_age:
                        if apply:
                            os.unlink(path)
                        freed += size
    return freed


def adopted_children():
    # A Linux subreaper adopts detached descendants when their parents exit.
    return map(int, Path(f"/proc/self/task/{os.getpid()}/children").read_text().split())


def memory_bytes(field):
    return next(int(line.split()[1]) * 1024 for line in Path("/proc/meminfo").read_text().splitlines()
                if line.startswith(f"{field}:"))


def memory_cap():
    return min(8 * GIB, memory_bytes("MemTotal") // 2)


def memory_high(cap):
    return cap * 3 // 4


def parallelism():
    # The host is someone's desktop: use at most half its cores, keep 4 GiB free for it,
    # and give each compiler job about 2 GiB of what remains.
    cpus = len(os.sched_getaffinity(0))
    # MemoryMax is an emergency limit. Planning to use all of it makes parallel
    # rustc processes reclaim each other's pages once they hit MemoryHigh.
    cap = memory_cap()
    limit = memory_high(cap) if scope_runtime() else cap
    budget = min(limit, memory_bytes("MemAvailable") - 4 * GIB)
    return max(1, min(cpus // 2, budget // (2 * GIB)))


def terminate(child):
    with contextlib.suppress(ProcessLookupError):
        os.killpg(child.pid, signal.SIGTERM)
    with contextlib.suppress(subprocess.TimeoutExpired):
        child.wait(timeout=1)
    with contextlib.suppress(ProcessLookupError):
        os.killpg(child.pid, signal.SIGKILL)
    child.wait()
    while children := list(adopted_children()):
        for pid in children:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
            with contextlib.suppress(ChildProcessError):
                os.waitpid(pid, 0)


# The host is a shared desktop. A transient scope gives each build its own memory and CPU
# budget, so a build that outgrows it is killed inside its scope instead of the kernel
# killing desktop or other projects' processes.
SCOPE = ("systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=app-build.slice",
         "-p", "CPUWeight=20")


def scope_runtime():
    runtime = os.environ.get("XDG_RUNTIME_DIR", "")
    if not runtime or not shutil.which("systemd-run"):
        return None
    # A systemd user manager can accept scope requests over its private socket
    # even on hosts that do not run a D-Bus user session.
    if not any(Path(runtime, socket).exists() for socket in ("systemd/private", "bus")):
        return None
    return runtime


def scoped(command, environment):
    runtime = scope_runtime()
    if not runtime:
        return command, environment
    cap = memory_cap()
    return [*SCOPE, "-p", f"MemoryHigh={memory_high(cap)}", "-p", f"MemoryMax={cap}", *command], {
        **environment, "XDG_RUNTIME_DIR": runtime,
    }


def run(command, **options):
    # Cargo tests and Gradle can create new process groups. Adopt descendants
    # so even those groups are cleaned up when the SSH connection closes.
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), "PR_SET_CHILD_SUBREAPER")
    connected()
    # Builds yield the CPU to the host's own desktop and services.
    os.nice(10)
    child = subprocess.Popen(command, stdin=subprocess.DEVNULL, start_new_session=True, **options)
    try:
        while child.poll() is None:
            # Reap exited orphans during the build so kill -0 does not report
            # them as live to tests that verify their own subprocess cleanup.
            for pid in adopted_children():
                if pid != child.pid:
                    os.waitpid(pid, os.WNOHANG)
            connected(0.2)
        return child.returncode if child.returncode >= 0 else 128 - child.returncode
    finally:
        terminate(child)


# Remote cargo only tests and checks: keep line tables for readable panics, drop the rest.
# Environment variables cannot wildcard packages, so dependencies go through --config.
CARGO_DEBUG_ENV = {"CARGO_PROFILE_DEV_DEBUG": "line-tables-only", "CARGO_PROFILE_TEST_DEBUG": "line-tables-only"}
CARGO_DEBUG_CONFIG = ('profile.dev.package."*".debug=0', 'profile.test.package."*".debug=0')


def cargo_command(cargo):
    toolchain = cargo[:1] if cargo[:1] and cargo[0].startswith("+") else []
    config = [part for setting in CARGO_DEBUG_CONFIG for part in ("--config", setting)]
    return ["cargo", *toolchain, *config, *cargo[len(toolchain):]]


def test_modules(source, settings):
    """Install the locked npm packages the Cargo tests load, unless this mirror already has them."""
    runtime = source / "build-output/runtime-support"
    installed = runtime / "node_modules/.package-lock.json"
    lock = runtime / "package-lock.json"
    wanted = source / "packages/agent-runtime/runtime-support/package-lock.json"
    # npm writes its own lock last, so an interrupted install is repeated.
    if not (installed.is_file() and lock.is_file() and lock.read_bytes() == wanted.read_bytes()):
        print("远端测试依赖缺失或已过期，正在安装", file=sys.stderr)
        environment = {**os.environ, **{key: str(value) for key, value in settings.items()}}
        if code := run(["bash", "scripts/install-runtime-support.sh"], cwd=source, env=environment):
            raise RuntimeError(f"远端测试依赖安装失败（退出码 {code}）")
    return runtime / "node_modules"


def build(root, workspace, operation, label, *args):
    holder = root / "build-holder"

    def queued():
        with contextlib.suppress(FileNotFoundError):
            owner = holder.read_text().strip()
            if owner:
                print(f"远端排队 · {operation} · 当前持有者 {owner}", file=sys.stderr)
                return
        print(f"远端排队 · {operation} · 持有者正在切换", file=sys.stderr)

    with build_slot(root, queued):
        connected()
        holder.write_text(f"{operation} {label} (PID {os.getpid()})\n")
        print(f"远端开始 · {operation} · {label}", file=sys.stderr)
        try:
            # The previous job may have used the space seen during source preparation.
            reclaim_for_build(root, keep=workspace.name)
            home = Path.home()
            jobs = str(parallelism())
            settings = {"HOME": root / "home", "VELUNE_REMOTE_ACCOUNT_HOME": home,
                        "PATH": f"{root}/go/bin:{root}/node/bin:{home}/.cargo/bin:/usr/local/bin:/usr/bin:/bin",
                        "RUSTUP_HOME": home / ".rustup", "CARGO_HOME": root / "cargo",
                        "CARGO_TARGET_DIR": workspace / "target",
                        "GOCACHE": root / "go-cache", "GOMODCACHE": root / "go-mod",
                        "GOTOOLCHAIN": "local", "GOMAXPROCS": jobs,
                        "CARGO_BUILD_JOBS": jobs, "VELUNE_BUILD_JOBS": jobs,
                        "RUST_TEST_THREADS": jobs, "NEXTEST_TEST_THREADS": jobs,
                        "LANG": os.environ.get("LANG", "C.UTF-8")}
            for name in ("HOME", "CARGO_HOME", "GOCACHE", "GOMODCACHE"):
                settings[name].mkdir(parents=True, exist_ok=True)
            source = workspace / "source"
            if operation == "cargo":
                relative, *cargo = args
                cwd = (source / relative).resolve()
                if not cwd.is_relative_to(source):
                    raise ValueError("Cargo 工作目录不在同步的工作树内")
                # Test fixtures look in /usr/local/bin before PATH; point them at the staged Node.
                node = root / "node/bin/node"
                wanted = (source / ".node-version").read_text().strip().split(".")[0]
                found = subprocess.run([str(node), "--version"], capture_output=True, text=True).stdout.strip() \
                    if node.is_file() else ""
                if not found.startswith(f"v{wanted}."):
                    raise RuntimeError(f"远端 {node} 需要 Node {wanted}，实际为 {found or '未安装'}；"
                                       "按 docs/deployment/development.md 安装后重试")
                settings["VELUNE_TEST_NODE"] = node
                if {"test", "t", "nextest"} & set(cargo[:3]):
                    settings["VELUNE_TEST_RUNTIME_MODULES"] = test_modules(source, settings)
                settings.update(CARGO_DEBUG_ENV)
                command = cargo_command(cargo)
            elif operation == "apple":
                cwd = source
                command = [sys.executable, "scripts/remote_apple_worker.py", str(root), *args]
            else:
                cwd = source
                command = ["bash", "scripts/remote-android-build.sh", str(root), *args]
            # Test fixtures canonicalize TMPDIR before binding Unix sockets.
            # Use a short physical path on disk; Linux /tmp can be a tmpfs.
            temporary_root = root / "tmp"
            # Cargo tests create sqlite stores and wait on fixed deadlines; fsync on the build
            # disk made them take seconds, so prefer RAM-backed /dev/shm when it has room.
            shm = Path("/dev/shm")
            if operation == "cargo" and shm.is_dir() and os.access(shm, os.W_OK) \
                    and shutil.disk_usage(shm).free >= 4 * 1024 ** 3:
                temporary_root = shm / f"velune-{os.getuid()}"
            temporary_root.mkdir(exist_ok=True)
            with tempfile.TemporaryDirectory(dir=temporary_root) as temporary:
                settings["TMPDIR"] = temporary
                command, environment = scoped(command, {key: str(value) for key, value in settings.items()})
                return run(command, cwd=cwd, env=environment)
        finally:
            holder.unlink(missing_ok=True)


def main():
    operation, key, *args = sys.argv[1:]
    if not KEY.fullmatch(key):
        raise ValueError("无效的工作树标识")
    os.umask(0o077)
    for signum in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(signum, stop)
    root = Path.home() / "velune-remote"
    if operation == "reserve":
        required, = args
        reclaim_for_build(root, required_free=int(required))
        return 0
    if operation in ("prune", "prune-preview"):
        live = parse_live(args) if args else None
        if operation == "prune-preview":
            prune(root, live=live, target=pressure_target(root), apply=False)
        else:
            reclaim_for_build(root, live=live, routine=True)
        return 0
    workspace = root / "worktrees" / key
    with worktree_lock(root, key):
        connected()
        if operation == "prepare":
            (workspace / "source").mkdir(parents=True, exist_ok=True)
            os.utime(workspace)
            try:
                live = parse_live(args) | {key} if args else None
                reclaim_for_build(root, keep=key, live=live, routine=True)
            except (OSError, ValueError, RuntimeError) as error:
                print(f"远端自动回收跳过：{error}", file=sys.stderr)
        elif operation == "reclaim":
            if workspace.exists():
                shutil.rmtree(workspace)
        elif operation == "collect":
            source = workspace / "source"
            paths = [path for path in args if (source / path).exists()]
            return run(["tar", "-cf", "-", "--", *paths], cwd=source)
        elif operation in ("cargo", "android", "apple"):
            os.utime(workspace)
            try:
                return build(root, workspace, operation, *args)
            finally:
                os.utime(workspace)
                # Queued jobs hold their mirror locks. Preparation may have found no idle mirror.
                try:
                    reclaim_for_build(root, keep=key)
                    minimum = max(low_free(root), APPLE_START_FREE_BYTES)
                    trim_test_binaries(workspace, min_age=0 if free_bytes(root) < minimum else 2 * 3600)
                    if free_bytes(root) < minimum:
                        trim_incremental(workspace)
                except (OSError, ValueError, RuntimeError) as error:
                    print(f"回收编译缓存失败，保留构建结果：{error}", file=sys.stderr)
        else:
            raise ValueError("无效的远端构建操作")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Disconnected:
        sys.exit(143)
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(f"远端构建：{error}")
