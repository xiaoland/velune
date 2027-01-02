#!/usr/bin/env python3

from __future__ import annotations

import argparse
import contextlib
import ctypes
import datetime as dt
import functools
import json
import math
import os
import platform
import re
import resource
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import admission_policy as policy
import build_gate
import build_queue
import build_request
import build_targets
import disk_footprint
import macos_preflight
import process_identity
import process_tree
from admission_state import alive, leases, publish_lease, remove_lease, tickets
from build_inputs import managed_snapshot
from build_lock import FileLock
from build_source import snapshot_identity
from remote_build import local_setting

GIB = policy.GIB
RESERVE = float(os.environ.get("VELUNE_ADMISSION_RESERVE_GIB", "1.5")) * GIB
RECHECK_SECONDS = 2.0
SAMPLE_SECONDS = 5.0

WORK_VOLUME = local_setting("VELUNE_BUILD_VOLUME")
WORKTREE = Path(__file__).resolve().parents[1]


def command_environment() -> dict[str, str]:
    environment = dict(os.environ)
    if platform.system() != "Darwin":
        return environment
    volume = Path(WORK_VOLUME) if WORK_VOLUME else None
    if volume is not None and volume.is_absolute() and os.path.ismount(volume):
        parts = ("tmp", "velune", WORKTREE.name)
        flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
        # Anchor creation to the open volume, including if it becomes unavailable
        # between the mount check and the first mkdir.
        with contextlib.ExitStack() as opened:
            parent = os.open(volume, flags)
            opened.callback(os.close, parent)
            device = os.fstat(parent).st_dev
            if not os.path.ismount(volume) or device != volume.stat().st_dev:
                raise OSError("构建卷挂载已改变，未创建临时目录")
            for name in parts:
                try:
                    os.mkdir(name, mode=0o700, dir_fd=parent)
                except FileExistsError:
                    pass
                parent = os.open(name, flags, dir_fd=parent)
                opened.callback(os.close, parent)
                if os.fstat(parent).st_dev != device:
                    raise OSError("构建卷临时目录已切换到其它卷")
        temporary = volume.joinpath(*parts)
        environment["PATH"] = str(WORKTREE / "scripts/admission-bin") + os.pathsep + environment.get("PATH", os.defpath)
    else:
        temporary = Path(subprocess.check_output(
            ["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"], text=True).strip()).resolve()
        if WORK_VOLUME:
            print("host-admission: 构建卷未挂载，使用系统临时目录", file=sys.stderr, flush=True)
    environment.update(TMPDIR=str(temporary), TMP=str(temporary), TEMP=str(temporary))
    return environment


def state_dir() -> Path:
    if override := os.environ.get("VELUNE_ADMISSION_DIR"):
        return Path(override)
    if platform.system() == "Darwin":
        base = subprocess.run(["getconf", "DARWIN_USER_TEMP_DIR"], capture_output=True, text=True).stdout.strip()
        return Path(base or tempfile.gettempdir()) / "velune-admission"
    return Path(os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir()) / f"velune-admission-{os.getuid()}"


def log_dir() -> Path:
    if override := os.environ.get("VELUNE_ADMISSION_LOG_DIR"):
        return Path(override)
    if platform.system() == "Darwin":
        return Path.home() / "Library/Logs/velune-dev"
    return Path.home() / ".local/state/velune-dev"



def user_idle_seconds() -> float | None:
    try:
        text = subprocess.check_output(["/usr/sbin/ioreg", "-c", "IOHIDSystem", "-r", "-d", "1", "-k", "HIDIdleTime"],
                                       text=True, timeout=5)
        return int(re.search(r'"HIDIdleTime" = (\d+)', text)[1]) / 1e9
    except (OSError, TypeError, subprocess.SubprocessError):
        return None


def memory() -> dict:
    if platform.system() == "Darwin":
        stats = subprocess.check_output(["/usr/bin/vm_stat"], text=True)
        page = int(re.search(r"page size of (\d+)", stats)[1])
        count = lambda name: int(re.search(rf"^{name}:\s+(\d+)", stats, re.M)[1])
        pressure, level, swap = subprocess.check_output(
            ["/usr/sbin/sysctl", "-n", "kern.memorystatus_vm_pressure_level", "kern.memorystatus_level", "vm.swapusage"],
            text=True).splitlines()

        def swap_bytes(name):
            amount, unit = re.search(rf"{name}\s*=\s*([\d.]+)([KMGT])", swap).groups()
            return int(float(amount) * 1024 ** ("KMGT".index(unit) + 1))

        return {
            "available": (count("Pages free") + count("Pages inactive") + count("Pages speculative") + count("Pages purgeable")) * page,
            "pressure": int(pressure), "memory_level": int(level),
            "swap_used": swap_bytes("used"), "swap_total": swap_bytes("total"),
            "swapins": count("Swapins") * page, "swapouts": count("Swapouts") * page,
            "compression": (count("Compressions") + count("Decompressions")) * page,
            "cpu_ticks": cpu_ticks(), "cpu_count": os.cpu_count() or 1,
        }
    if Path("/proc/meminfo").exists():
        info = dict(re.findall(r"^(\w+):\s+(\d+) kB", Path("/proc/meminfo").read_text(), re.M))
        vm = dict(re.findall(r"^(\w+) (\d+)$", Path("/proc/vmstat").read_text(), re.M))
        available = int(info["MemAvailable"]) * 1024
        return {
            "available": available, "pressure": 1 if available > 0.1 * int(info["MemTotal"]) * 1024 else 2,
            "swap_used": (int(info["SwapTotal"]) - int(info["SwapFree"])) * 1024,
            "swapins": int(vm.get("pswpin", 0)) * 4096, "swapouts": int(vm.get("pswpout", 0)) * 4096,
        }
    return {"available": 1 << 50, "pressure": 1, "swap_used": 0, "swapins": 0, "swapouts": 0}


@functools.cache
def cpu_host():
    mach = ctypes.CDLL(None)
    mach.mach_host_self.restype = ctypes.c_uint32
    mach.host_statistics.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_void_p,
                                     ctypes.POINTER(ctypes.c_uint32)]
    mach.host_statistics.restype = ctypes.c_int
    return mach, mach.mach_host_self()


def cpu_ticks():
    # Mach HOST_CPU_LOAD_INFO: user, system, idle, nice cumulative ticks.
    mach, host = cpu_host()
    ticks = (ctypes.c_uint32 * 4)()
    count = ctypes.c_uint32(4)
    if mach.host_statistics(host, 3, ctypes.byref(ticks), ctypes.byref(count)) != 0:
        raise OSError("host_statistics HOST_CPU_LOAD_INFO failed")
    return list(ticks)


class RusageInfo(ctypes.Structure):
    # rusage_info_v0 from <sys/resource.h>.
    _fields_ = [("uuid", ctypes.c_uint8 * 16), *((name, ctypes.c_uint64) for name in (
        "user_time", "system_time", "pkg_idle_wkups", "interrupt_wkups", "pageins",
        "wired_size", "resident_size", "phys_footprint", "proc_start_abstime", "proc_exit_abstime"))]


@functools.cache
def footprint_reader():
    """macOS physical footprint keeps counting pages the compressor or swap took. RSS drops exactly when
    memory runs short, so it understated a 4 GiB Gradle build as 0.3 GiB and taught admission to overcommit."""
    if platform.system() != "Darwin":
        return None
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
    info = RusageInfo()

    def read(pid: int) -> int | None:
        return info.phys_footprint if libproc.proc_pid_rusage(pid, 0, ctypes.byref(info)) == 0 else None
    return read


def process_tree_memory() -> dict[int, int]:
    """Bytes each process and its descendants occupy: footprint on macOS, RSS elsewhere or when unreadable."""
    rows = subprocess.run(["ps", "-axo", "pid=,ppid=,rss="], capture_output=True, text=True).stdout.split("\n")
    footprint = footprint_reader()
    parent, own = {}, {}
    for row in rows:
        fields = row.split()
        if len(fields) == 3:
            pid, ppid, rss = map(int, fields)
            parent[pid], own[pid] = ppid, (footprint and footprint(pid)) or rss * 1024
    total = dict(own)
    for pid, rss in own.items():
        seen, ancestor = set(), parent.get(pid)
        while ancestor and ancestor in own and ancestor not in seen:
            seen.add(ancestor)
            total[ancestor] += rss
            ancestor = parent.get(ancestor)
    return total


def headroom(current: list[dict], mem: dict, trees: dict[int, int]) -> int:
    return policy.headroom(current, mem, trees, RESERVE)


def request_state():
    request_id = os.environ.get("VELUNE_BUILD_QUEUE_ID")
    directory = os.environ.get("VELUNE_BUILD_QUEUE_DIR")
    if not request_id or not directory:
        return None, None, None
    return directory, request_id, build_queue.load_request(directory, request_id)


def stale_request():
    directory, _, record = request_state()
    return directory and (not record or (record["state"] in build_queue.TERMINAL and not record.get("runner")) or
                          (record["state"] == "waiting" and build_queue.dead_active(directory, record)))


class AdmissionCanceled(Exception):
    pass


def admit(label: str, cost: float, directory: Path, *, gated=False, shared_lock=None,
          priority=False, legacy_owner=False, canceled=lambda: False):
    directory.mkdir(parents=True, exist_ok=True)
    started, announced = time.monotonic(), None
    previous, previous_at = None, None
    pid = os.getpid()
    darwin = platform.system() == "Darwin"
    legacy_path = build_gate.lock_path() if darwin else None
    pressure_check = os.environ.get("VELUNE_ADMISSION_PRESSURE_CHECK", "1") != "0"
    # Register atomically under the same short lock as every admission decision.
    with FileLock(directory / "decide.lock"):
        identity = f"wait-{time.time_ns():020d}-{pid}.json"
        ticket = directory / identity
        job = dict(id=identity, pid=pid, owner_start=process_identity.start_time(pid), label=label,
                   cwd=os.getcwd(), cost=cost, arrived=time.time(), shared=shared_lock is not None,
                   priority=priority, legacy_owner=legacy_owner, gated=gated, reason="等待资源决策",
                   lock_path=str(shared_lock) if shared_lock is not None else None)
        build_queue.write_json(ticket, job)
    try:
        while True:
            if canceled() or stale_request():
                raise AdmissionCanceled()
            with FileLock(directory / "decide.lock"):
                identities = process_identity.process_table()
                if pid not in identities:
                    raise RuntimeError("无法验证主机准入进程身份")
                current = leases(directory, reap=True, identities=identities)
                waiting = tickets(directory, reap=True, identities=identities)
                try:
                    mem = memory()
                    if darwin and gated and (idle := user_idle_seconds()) is not None:
                        mem["user_idle_s"] = idle
                    now = time.monotonic()
                    measured = policy.rates(mem, previous, now - previous_at if previous_at is not None else 0)
                    previous, previous_at = mem, now
                    trees = process_tree_memory() if current else {}
                    room = headroom(current, mem, trees)
                except (OSError, ValueError, TypeError, AttributeError, KeyError, subprocess.SubprocessError) as error:
                    if not gated:
                        raise
                    print(f"host-admission: 无法读取资源信号：{error}", file=sys.stderr, flush=True)
                    mem, measured, room, trees = None, {}, 0, {}
                # Probe the same legacy lock for *all* waiting shared tasks, even
                # if this caller is memory-only. No blocking lock under decide.
                lock_path = next((Path(item["lock_path"]) for item in waiting if item.get("lock_path")), None)
                if shared_lock is not None:
                    lock_path = shared_lock
                fd = build_gate.try_shared_lock(lock_path) if lock_path else None
                try:
                    selected, reasons = policy.choose(waiting, current, mem, measured, room, time.time(),
                                                       darwin=darwin, lock_available=lock_path is None or fd is not None,
                                                       pressure_check=pressure_check,
                                                       legacy_priority=darwin and build_gate.legacy_priority_pending(legacy_path))
                    if selected == identity and not canceled() and not stale_request():
                        since = dt.datetime.now().isoformat(timespec="milliseconds")
                        snapshot = {"memory": mem, "rates": measured, "headroom_gib": room / GIB,
                                    "active": [{"pid": item["pid"], "cost": item["cost"], "label": item["label"],
                                                "footprint_gib": trees.get(item["pid"], 0) / GIB} for item in current]}
                        entry = dict(job, since=since, snapshot=snapshot)
                        if darwin and not legacy_owner:
                            # Old installed entry points honor VELUNE_BUILD_LOCK_PATH
                            # but recognize reentry only via lockf ancestry. Give
                            # descendants a private compatibility lock while this
                            # supervisor retains the outer lease and any shared lock.
                            entry["nested_lock"] = str(directory / f"nested-{identity[5:-5]}.lock")
                        lease = publish_lease(directory, entry)
                        if shared_lock is not None:
                            granted_fd, fd = fd, None
                        else:
                            granted_fd = None
                        ticket.unlink(missing_ok=True)
                        return lease, time.monotonic() - started, granted_fd, entry
                    reason = reasons.get(identity, "等待先到的任务取得准入")
                    job["reason"] = reason
                    build_queue.write_json(ticket, job)
                finally:
                    if fd is not None:
                        os.close(fd)
            # Readings change on every poll; only a new kind of reason is news.
            state = (re.sub(r"[-\d.]+", "", reason), tuple(item["pid"] for item in current))
            if state != announced:
                holders = ", ".join(f"{item['label']} ({item.get('cwd', '?')})" for item in current) or "无"
                print(f"host-admission: {label} 等待 {time.monotonic() - started:.1f}s · {reason} · 运行中：{holders}",
                      file=sys.stderr, flush=True)
                announced = state
            time.sleep(RECHECK_SECONDS)
    finally:
        ticket.unlink(missing_ok=True)


def append_log(name: str, record: dict) -> None:
    directory = log_dir()
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / name).open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(record, ensure_ascii=False) + "\n")


ESTIMATES = [
    (r"package-macos|--profile release|build-macos-release|build-ios-release", 6),
    (r"build-(macos|ios|android)|gradlew|xcodebuild|swift (build|run|test)|assemble-android", 4),
    (r"cargo (test|nextest|clippy|build)|tests/acceptance", 3),
    (r"cargo (check|doc)", 2),
]


def estimate(command: list[str]) -> float:
    text = " ".join(command)
    return next((cost for pattern, cost in ESTIMATES if re.search(pattern, text)), 2)


def observed_peak(label: str) -> float | None:
    try:
        lines = (log_dir() / "admission.jsonl").read_text().splitlines()[-5000:]
    except OSError:
        return None
    # Older records hold RSS, which understates exactly the builds that pushed the host into swap.
    peaks = []
    quoted = json.dumps(label, ensure_ascii=False)
    for line in lines:
        if quoted not in line:
            continue
        try:
            entry = json.loads(line)
            # A build that failed early never reached its real peak.
            if entry.get("label") == label and "footprint_gib" in entry and entry.get("exit") == 0:
                peaks.append(entry["footprint_gib"])
        except (ValueError, TypeError):
            continue
    peaks = sorted(peaks[-20:])
    return max(0.5, peaks[int(0.9 * (len(peaks) - 1))]) if len(peaks) >= 3 else None


UNMEASURED = re.compile(r"gradle|build-android|assemble-android")


def python_script(command: list[str]) -> Path | None:
    tool, *args = command
    if Path(tool).name not in ("python", "python3"):
        return None
    if args[:1] == ["-B"]:
        args = args[1:]
    return Path(args[0]).resolve() if args and not args[0].startswith("-") else None


def checks_local_mac_copy(command: list[str]) -> bool:
    # Only the default bundle is protected by this worktree's macos.lock.
    # argparse accepts abbreviated --app and --app=... as well.
    return (python_script(command) == Path(__file__).resolve().with_name("check-macos-composer.py")
            and not any(arg.partition("=")[0] in {"--a", "--ap", "--app"} for arg in command))


def direct_command(command: list[str]) -> list[str] | None:
    """Skip the heavy queue for known non-builds, or let the build own admission."""
    tool, *args = command
    name = Path(tool).name
    if name == "rustfmt":
        return command
    if name == "cargo":
        if args and args[0].startswith("+"):
            args = args[1:]
        if args[:1] == ["fmt"]:
            return command
        # Do not mistake e.g. "cargo test -- --help" for Cargo's own help.
        if (len(args) == 2 and args[0] in {"build", "check", "test", "run", "bench", "doc", "rustc", "clippy", "b", "c", "t", "r"}
                and args[1] in {"--help", "-h"}):
            return command
    if name == "xcrun" and args[:1] == ["swiftc"]:
        name, args = "swiftc", args[1:]
    if name == "swiftc" and args[:2] == ["-frontend", "-parse"] and args[2:] and all(
            not arg.startswith(("-", "@")) and arg.endswith(".swift") for arg in args[2:]):
        return command
    scripts = Path(__file__).resolve().parent
    script = python_script(command)
    if script in (scripts / "check-client-i18n.py", scripts / "macos-preview.py"):
        return command
    # A wrapper outside build-support would queue even verified Mac cache hits.
    script = args if name == "bash" else command
    if (script and script[1:] in ([], ["--profile", "dev"])
            and Path(script[0]).resolve() == scripts / "build-macos.sh"):
        return [*command, "--admit"]
    return None


def register_velune_build(command: list[str]):
    request = build_targets.script_request(command, Path(__file__).resolve().parent)
    if request is None:
        return None, None
    root, target = request
    platform_name, profile = target["platform"], target["profile"]
    if platform_name == "macos":
        problem = macos_preflight.problem(root, platform_name)
        if problem:
            print(problem, file=sys.stderr)
            return None, 1
    snapshot = managed_snapshot(root, platform_name, profile, native_only=False)
    identity = snapshot_identity(snapshot)
    state = root / "build-output/build-state/queue"
    return build_request.register_or_rerequest(root, state, target, profile, identity, native_only=False)


def run(args) -> int:
    from remote_android import remote_admission_command
    from remote_build import RemoteError
    from remote_cargo import remote_command
    if os.environ.get("VELUNE_ADMISSION_LEASE"):
        # The supervisor owns both the reservation and legacy interoperability.
        os.execvp(args.command[0], args.command)
    try:
        remote = None if args.user_priority or args.gate_start is not None else remote_command(args.command, WORKTREE)
        remote = remote or remote_admission_command(args.command, WORKTREE)
    except RemoteError as error:
        print(error, file=sys.stderr)
        return 1
    if remote:
        os.execvpe(remote[0], remote, command_environment())
    if Path(args.command[0]).name == "agent-build":
        args.command = args.command[1:]
        if not args.command:
            raise ValueError("agent-build 需要一条命令")
        args.force_gate = True
    direct = (direct_command(args.command) if not args.user_priority and args.cost is None and args.label is None
              and not args.force_gate else None)
    if not args.user_priority and not os.environ.get("VELUNE_BUILD_QUEUE_ID"):
        _queue_record, merged = register_velune_build(args.command)
        if merged is not None:
            return merged
    if direct:
        os.execvp(direct[0], direct)
    ancestors = build_gate.current_ancestors()
    darwin = platform.system() == "Darwin"
    gated = darwin and (args.force_gate or args.gate_start is not None or build_gate.enabled(ancestors))
    priority = args.user_priority and darwin
    needs_lock = darwin and (priority or (not args.memory_only and
                                         (args.force_gate or not checks_local_mac_copy(args.command))))
    path = build_gate.lock_path() if darwin else None
    legacy_owner = path is not None and any(build_gate.locks_path(process, path) for process in ancestors)
    shared_lock = path if needs_lock and not legacy_owner else None
    args.label = args.label or " ".join(Path(part).name if i == 0 else part for i, part in enumerate(args.command[:3]))
    if args.cost is None:
        from apple_builder import admission_label
        args.label = admission_label(args.command, args.label)
        daemon = not gated and UNMEASURED.search(" ".join(args.command))
        measured = None if daemon else observed_peak(args.label)
        # External jobs pay for transfer and packaging here. Learn their peaks separately.
        initial = 2 if args.label.endswith(" (external)") else estimate(args.command)
        args.cost = measured if measured is not None else initial
    if not math.isfinite(args.cost) or args.cost < 0:
        raise ValueError("构建内存预估必须为有限非负数")
    return run_admitted(args, gated=gated or priority, shared_lock=shared_lock, priority=priority, legacy_owner=legacy_owner)


def run_admitted(args, *, gated, shared_lock, priority, legacy_owner):
    directory = state_dir()
    gate_seconds = max(0, time.monotonic() - args.gate_start) if args.gate_start is not None else 0
    child, lease, lock_fd, entry = None, None, None, None
    interrupted = None
    code = 1

    def cancel(signum, _frame):
        nonlocal interrupted
        interrupted = signum
        if child is not None:
            # macOS reports EPERM when the group only has an unreaped child left.
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(child.pid, signum)

    handlers = {sig: signal.signal(sig, cancel) for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    try:
        ensure_recorder(directory)
        lease, waited, lock_fd, entry = admit(args.label, args.cost, directory, gated=gated, shared_lock=shared_lock,
                                               priority=priority, legacy_owner=legacy_owner, canceled=lambda: interrupted is not None)
        if waited >= 1:
            print(f"host-admission: admitted {args.label} after {waited:.0f}s", file=sys.stderr, flush=True)
        if interrupted or stale_request():
            raise AdmissionCanceled()
        if args.cost >= 2:
            from remote_build import local_setting
            if local_setting("VELUNE_BUILD_DISK_RECLAIM", WORKTREE) == "1":
                from build_disk import automatic
                automatic(WORKTREE)
        child_environment = command_environment()
        child_environment.update(VELUNE_ADMISSION_LEASE=args.label, VELUNE_ADMISSION_GATE_S=f"{gate_seconds:.3f}",
                                 VELUNE_ADMISSION_WAITED_S=f"{waited:.3f}")
        if entry.get("nested_lock"):
            child_environment["VELUNE_BUILD_LOCK_PATH"] = entry["nested_lock"]
        if interrupted or stale_request():
            raise AdmissionCanceled()
        started_at, started = dt.datetime.now(), time.monotonic()
        cpu_before = child_cpu_seconds()
        group = {"process_group": 0} if sys.version_info >= (3, 11) else {"start_new_session": True}
        child = subprocess.Popen(args.command, **group, env=child_environment)
        child_start = process_identity.start_time(child.pid)
        entry.update(child_pid=child.pid, child_start=child_start)
        build_queue.write_json(lease, entry)
        if interrupted:
            cancel(interrupted, None)
        peak, last_sample = 0, started
        while True:
            with contextlib.suppress(subprocess.TimeoutExpired):
                code = child.wait(timeout=min(RECHECK_SECONDS, SAMPLE_SECONDS))
                break
            if stale_request() or interrupted:
                process_tree.terminate_process_group(child.pid, child_start)
                code = child.wait()
                break
            if time.monotonic() - last_sample >= SAMPLE_SECONDS:
                peak = max(peak, process_tree_memory().get(child.pid, 0))
                last_sample = time.monotonic()
        if interrupted or code != 0 and os.environ.get("VELUNE_BUILD_QUEUE_ID"):
            process_tree.terminate_process_group(child.pid, child_start)
        if stale_request():
            code = 3
        append_log("admission.jsonl", {"at": dt.datetime.now().isoformat(timespec="seconds"), "label": args.label,
                                       "cost": args.cost, "gate_s": round(gate_seconds, 3), "waited_s": round(waited, 3),
                                       "started_at": started_at.isoformat(timespec="milliseconds"),
                                       "duration_s": round(time.monotonic() - started, 3),
                                       "cpu_s": round(child_cpu_seconds() - cpu_before, 3),
                                       "admission": entry["snapshot"], "priority": priority, "memory_only": not shared_lock and not legacy_owner,
                                       "footprint_gib": round(peak / GIB, 2), "exit": code, "cwd": os.getcwd()})
    except AdmissionCanceled:
        code = 128 + interrupted if interrupted else 3
        if not interrupted:
            print("host-admission: 排队中的构建请求已被更新的输入取代，未执行旧输入构建", file=sys.stderr, flush=True)
    finally:
        if child is not None and child.poll() is None:
            process_tree.terminate_process_group(child.pid, entry.get("child_start"))
            child.wait()
        if lease is not None:
            remove_lease(lease, entry)
        if lock_fd is not None:
            os.close(lock_fd)
        for sig, handler in handlers.items():
            signal.signal(sig, handler)
        queue_dir, request_id, record = request_state()
        if record and record.get("state") in build_queue.ACTIVE:
            if interrupted:
                build_queue.cancel_unfinished(queue_dir, request_id)
            else:
                build_queue.finish(queue_dir, request_id, "done" if code == 0 else "failed", exit_code=code,
                                   reason="launcher-exited-before-result")
    return 128 - code if code < 0 else code


def child_cpu_seconds():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def status(_args) -> int:
    if platform.system() == "Darwin":
        path = build_gate.lock_path()
        processes = build_gate.processes()
        pid, command, workspace = build_gate.holder(path, processes)
        if pid is not None:
            print(f"旧入口独占构建锁 · {command} (PID {pid}) · {workspace}")
        for waiter, pending_workspace in build_gate.lock_waiters(path, processes):
            print(f"  旧入口等待独占构建锁 · PID {waiter} · {pending_workspace}")
    current = leases(state_dir())
    mem, trees = memory(), process_tree_memory()
    print(f"available {mem['available'] / GIB:.1f} GiB, pressure {mem['pressure']}, swap used {mem['swap_used'] / GIB:.1f} GiB, "
          f"headroom after admitted jobs {headroom(current, mem, trees) / GIB:.1f} GiB (reserve {RESERVE / GIB:.1f})")
    for lease in current:
        print(f"  running {lease['label']} pid {lease['pid']} cost {lease['cost']} GiB, now {trees.get(lease['pid'], 0) / GIB:.1f} GiB, since {lease['since']} · {lease.get('cwd', '?')}")
    for ticket in tickets(state_dir()):
        waited = time.time() - ticket["arrived"]
        print(f"  waiting {ticket['label']} pid {ticket['pid']} for {waited:.0f}s · {ticket['reason']} · {ticket['cwd']}")
    return 0


def top_processes(count: int) -> list[list]:
    if platform.system() != "Darwin":
        rows = subprocess.run(["ps", "-eo", "rss=,comm=", "--sort=-rss"], capture_output=True, text=True).stdout.splitlines()[:count]
        return [[row.split(None, 1)[1], round(int(row.split()[0]) / (1 << 20), 2)] for row in rows]
    text = subprocess.run(["top", "-l", "1", "-o", "mem", "-n", str(count), "-stats", "command,mem"], capture_output=True, text=True).stdout
    units = {"B": 1 / GIB, "K": 1 / (1 << 20), "M": 1 / 1024, "G": 1.0}
    found = []
    for line in text.splitlines()[-count:]:
        match = re.match(r"^(.*?)\s+(\d+)([BKMG])\+?-?\s*$", line)
        if match:
            found.append([match.group(1).strip(), round(int(match.group(2)) * units[match.group(3)], 2)])
    return found


def record(args) -> int:
    previous, last_top = memory(), 0.0
    previous_at = time.monotonic()
    while True:
        time.sleep(args.interval)
        now, mem = time.time(), memory()
        sampled_at = time.monotonic()
        elapsed = sampled_at - previous_at
        previous_at = sampled_at
        sample = {"at": dt.datetime.now().isoformat(timespec="seconds"), "available_gib": round(mem["available"] / GIB, 2),
                  "pressure": mem["pressure"], "swap_used_gib": round(mem["swap_used"] / GIB, 2),
                  **{key.replace("swapins", "swapin").replace("swapouts", "swapout"): round(value, 1)
                     for key, value in policy.rates(mem, previous, elapsed).items()},
                  "leases": [[lease["label"], lease["cost"]] for lease in leases(state_dir())]}
        if now - last_top >= args.top_interval:
            sample["top_gib"], last_top = top_processes(8), now
        previous = mem
        append_log(f"pressure-{dt.date.today().isoformat()}.jsonl", sample)
        for old in sorted(log_dir().glob("pressure-*.jsonl"))[:-args.keep_days]:
            old.unlink(missing_ok=True)


def recorder_pid(directory: Path) -> int | None:
    try:
        pid = int((directory / "recorder.pid").read_text())
    except (OSError, ValueError):
        return None
    return pid if alive(pid) else None


def ensure_recorder(directory: Path) -> None:
    if os.environ.get("VELUNE_ADMISSION_RECORDER") == "0":
        return
    directory.mkdir(parents=True, exist_ok=True)
    with FileLock(directory / "recorder.lock"):
        if recorder_pid(directory):
            return
        child = subprocess.Popen([sys.executable, "-B", str(Path(__file__).resolve()), "record"], start_new_session=True,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        (directory / "recorder.pid").write_text(str(child.pid))


def recorder(args) -> int:
    directory = state_dir()
    if args.command == "start":
        ensure_recorder(directory)
    pid = recorder_pid(directory)
    if args.command == "stop" and pid:
        os.kill(pid, signal.SIGTERM)
        print(f"stopped recorder {pid}")
        return 0
    print(f"recorder {'running, pid ' + str(pid) if pid else 'stopped'}; samples in {log_dir()}")
    return 0 if pid or args.command == "stop" else 1


def recent_records(paths, since):
    for path in paths:
        try:
            with path.open(encoding="utf-8") as log:
                for line in log:
                    try:
                        record = json.loads(line)
                        at = dt.datetime.fromisoformat(record["at"])
                        if at >= since:
                            yield at, record
                    except (ValueError, KeyError, TypeError):
                        continue
        except FileNotFoundError:
            continue


def pressure_periods(samples):
    # The recorder samples every 10 seconds by default. Don't merge across gaps.
    previous, period = None, None
    for at, sample in samples:
        adjacent = previous is not None and at - previous[0] <= dt.timedelta(seconds=30)
        swap = sample["swap_used_gib"]
        growth = swap - previous[1] if adjacent else 0
        high = sample["pressure"] >= 2 or growth >= 64 / 1024
        if period and (not adjacent or not high):
            yield period
            period = None
        if high:
            if period is None:
                start = previous[0] if growth >= 64 / 1024 else at
                period = (start, at, sample["pressure"], max(0, growth))
            else:
                start, _, peak, swap_growth = period
                period = (start, at, max(peak, sample["pressure"]), swap_growth + max(0, growth))
        previous = at, swap
    if period:
        yield period


def report(args) -> int:
    since = dt.datetime.now() - dt.timedelta(days=args.days)
    directory = log_dir()
    by_label = {}
    for _, entry in recent_records([directory / "admission.jsonl"], since):
        count, total, longest, peak, gate = by_label.get(entry["label"], (0, 0, 0, 0, 0))
        lock_time = entry.get("gate_s", 0)
        wait = entry["waited_s"] + lock_time
        by_label[entry["label"]] = count + 1, total + wait, max(longest, wait), max(peak, entry.get("footprint_gib", 0)), gate + lock_time
    ordered = sorted(by_label.items(), key=lambda item: (-item[1][2], item[0]))
    samples = sorted(recent_records(directory.glob("pressure-*.jsonl"), since), key=lambda pair: pair[0])
    periods = list(pressure_periods(samples))
    disk = disk_footprint.report(args.disk_min_free_gib)
    if args.json:
        print(json.dumps({
            "days": args.days, "since": since.isoformat(),
            "admission": [dict(label=label, count=count, total_wait_s=total, gate_s=gate,
                               longest_wait_s=longest, footprint_gib=peak)
                          for label, (count, total, longest, peak, gate) in ordered],
            "pressure_samples": len(samples),
            "pressure_periods": [dict(start=start.isoformat(), end=end.isoformat(), pressure=pressure, swap_growth_gib=growth)
                                 for start, end, pressure, growth in periods],
            "disk": disk,
        }, ensure_ascii=False))
        return 0
    print(f"最近 {args.days} 天的已完成准入（{since:%Y-%m-%d %H:%M} 起）")
    print("次数\t累计等待(s)\t其中构建锁(s)\t最长等待(s)\t峰值(GiB)\t标签")
    for label, (count, total, longest, peak, gate) in ordered:
        print(f"{count}\t{total:.1f}\t{gate:.1f}\t{longest:.1f}\t{peak:.2f}\t{label}")
    if not by_label:
        print("无准入记录")
    print("\n内存压力时段（压力 ≥ 2 或相邻样本 swap 增长 ≥ 64 MiB，超过 30 秒的采样间隔分开）")
    for start, end, pressure, growth in periods:
        print(f"{start:%Y-%m-%d %H:%M:%S} ～ {end:%Y-%m-%d %H:%M:%S}  压力 {pressure}  swap 累计增长 {growth:.2f} GiB")
    if not samples:
        print("无压力记录")
    elif not periods:
        print("无达到阈值的时段")
    disk_footprint.print_report(disk)
    return 0


def run_arguments(runner):
    runner.add_argument("--cost", type=float, help="expected peak memory of the command, GiB (default: estimated from the command)")
    runner.add_argument("--label", help="name in logs and in the wait message (default: the command)")
    runner.add_argument("--user-priority", action="store_true", help="reserve the Mac build lock for a user-triggered reinstall")
    runner.add_argument("--memory-only", action="store_true", help=argparse.SUPPRESS)
    runner.add_argument("--force-gate", action="store_true", help=argparse.SUPPRESS)
    # Kept for old already-launched lockf wrappers executing an updated worktree.
    runner.add_argument("--gate-start", type=float, help=argparse.SUPPRESS)
    runner.add_argument("command", nargs=argparse.REMAINDER)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description='Manage development builds and report host lock and memory waits.')
    commands = parser.add_subparsers(dest="action", required=True)
    runner = commands.add_parser("run", help="wait for memory, then run a command")
    run_arguments(runner)
    commands.add_parser("status", help="show leases and current headroom")
    summary = commands.add_parser("report", help="summarize admission waits, memory pressure and internal disk use")
    summary.add_argument("--days", type=int, default=7)
    summary.add_argument("--json", action="store_true", help="output the report as JSON")
    summary.add_argument("--disk-min-free-gib", type=disk_footprint.positive_number, default=20,
                         help="warn when internal disk space falls below this threshold (GiB, default: 20)")
    sampler = commands.add_parser("record", help="sample host memory pressure in the foreground")
    sampler.add_argument("--interval", type=float, default=10)
    sampler.add_argument("--top-interval", type=float, default=60)
    sampler.add_argument("--keep-days", type=int, default=3)
    control = commands.add_parser("recorder", help="start, stop or check the background pressure recorder")
    control.add_argument("command", choices=["start", "stop", "status"])
    args = parser.parse_args(argv)
    if args.action == "run":
        args.command = args.command[1:] if args.command[:1] == ["--"] else args.command
        if not args.command:
            parser.error("run needs a command after --")
    if args.action == "report" and args.days < 1:
        parser.error("--days 必须至少为 1")
    return {"run": run, "status": status, "report": report, "record": record, "recorder": recorder}[args.action](args)


if __name__ == "__main__":
    sys.exit(main())
