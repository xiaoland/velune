"""Budgeted build-cache reclamation on a configured volume. No automatic writes without opt-in."""
from __future__ import annotations

import argparse
import contextlib
import datetime as dt
import json
import os
import re
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

from build_lock import FileLock
from build_tree import CARGO_DIRS, CARGO_LOCKS, Inspection, cargo_cache_paths, inspect_tree, remove_tree
from reclaim_worktree import registered_worktrees as worktrees
from remote_build import local_setting

GIB = 1 << 30
VOLUME_SETTING = "VELUNE_BUILD_VOLUME"
SETTING = "VELUNE_BUILD_DISK_RECLAIM"
BUDGET = 100 * GIB
FREE_FLOOR = 20 * GIB
MERGED_AGE = 30 * 60
DEVELOPING_AGE = 6 * 3600
EMERGENCY_AGE = 30 * 60
COLD_AGE = 3 * 86400
PRIMARY_AGE = 2 * 86400
LOG_LIMIT = 1024 * 1024
# Each removal repeats every ownership check. Most trees are tiny and together hold about 4% of the space.
MIN_SIZE = 64 << 20
PLATFORMS = ("macos", "ios", "android", "windows", "bindgen", "macos-development")
ANDROID_BUILDS = ("app/android/build", "app/android/app/build", "app/android/bindings/build")
DOMAINS = ("target", "target-legacy", ".build", "build-output", "app/android/.gradle",
           "app/android/.kotlin", *ANDROID_BUILDS)
CARGO_DOMAINS = ("target", "build-output/cross-rust", "build-output/build-tools")
COLD_DIRS = ("build-output/macos-dev", "build-output/macos-dev-release",
             "build-output/ios/Build/Products", "build-output/ios/SourcePackages",
             ".build/repositories", ".build/checkouts", "build-output/remote-source",
             "build-output/native-reuse", "build-output/apple-native")
OWNED = {
    "swift": (".build/apple/Intermediates.noindex", ".build/apple/Products",
              ".build/apple/ModuleCache.noindex", ".build/apple/SDKStatCaches.noindex"),
    "ios": ("build-output/ios/Build/Intermediates.noindex", "build-output/ios/Index.noindex",
            "build-output/ios/ModuleCache.noindex", "build-output/ios/SDKStatCaches.noindex",
            "build-output/ios/SourcePackages/artifacts"),
    "generated": ("build-output/ios-generated", "build-output/android-bindings",
                  "build-output/android-native", "build-output/android-licenses",
                  "build-output/bindings", "build-output/swift-bindings", "build-output/swift-ffi"),
}

@dataclass(frozen=True)
class Candidate:
    path: Path
    owner: Path
    kind: str


@dataclass
class Item:
    candidate: Candidate
    info: Inspection
    reason: str
    allocated: int = 0
    selected: bool = False


@dataclass
class Result:
    items: list[Item]
    selected_bytes: int = 0
    removed_bytes: int = 0
    total_bytes: int = 0


def git_protection(items):
    """One ignored/tracked/untracked query per worktree, including before deletion."""
    groups = {}
    for item in items:
        if item.kind not in {"protected", "native-temp"}:
            groups.setdefault(item.owner, []).append(item.path)
    blocked = set()
    for root, paths in groups.items():
        relative = {path.relative_to(root).as_posix(): path for path in paths}
        command = ["git", "-C", str(root)]
        ignored = subprocess.run([*command, "check-ignore", "-z", "--stdin"],
                                 input="\0".join(relative) + "\0", text=True, capture_output=True)
        if ignored.returncode not in (0, 1):
            blocked.update(paths)
            continue
        ignored_names = set(ignored.stdout.split("\0"))
        files = subprocess.check_output([*command, "ls-files", "-z", "--cached", "--others",
                                          "--exclude-standard", "--", *relative], text=True)
        containing = {parent.as_posix() for name in files.split("\0") if name
                      for parent in (Path(name), *Path(name).parents)}
        blocked.update(path for name, path in relative.items() if name not in ignored_names or name in containing)
    return blocked


def candidates(root, *, cold=False):
    owned = [Candidate(root / path, root, kind) for kind, paths in OWNED.items() for path in paths]
    owned.extend(Candidate(path, root, "cargo") for domain in CARGO_DOMAINS
                 for path in cargo_cache_paths(root / domain, CARGO_DIRS))
    for base in ANDROID_BUILDS:
        owned.extend(Candidate(root / base / name, root, "android")
                     for name in ("intermediates", "generated", "tmp", "kotlin", "kspCaches"))
    if cold:
        cold_paths = [root / path for path in COLD_DIRS]
        owned = [item for item in owned if not any(path in item.path.parents for path in cold_paths)]
        owned.extend(Candidate(path, root, "cold") for path in cold_paths if path.is_dir() or path.is_symlink())
        for domain in CARGO_DOMAINS:
            owned.extend(Candidate(path, root, "cold") for path in
                         cargo_cache_paths(root / domain, (), products=True)
                         if path.is_file() or path.is_symlink())
    return [item for item in owned if item.kind == "cold" or item.path.is_dir() or item.path.is_symlink()]


def inventory(root, *, cold=False):
    """Partition all build domains, including mixed and unknown directories."""
    owned = {item.path: item for item in candidates(root, cold=cold)}
    parents = {parent for path in owned for parent in path.parents}
    pending = [root / name for name in DOMAINS]
    while pending:
        path = pending.pop()
        if not path.exists() and not path.is_symlink():
            continue
        if path in owned:
            yield owned[path]
        elif path in parents and path.is_dir() and not path.is_symlink():
            pending.extend(path.iterdir())
        else:
            yield Candidate(path, root, "protected")


def temp_candidates(temp, roots):
    names = {root.name for root in roots}
    if not temp.is_dir() or temp.is_symlink():
        return
    for owner in temp.iterdir():
        if owner.is_dir() and not owner.is_symlink() and owner.name not in names:
            for path in owner.iterdir():
                if re.fullmatch(r"velune-(ios|android)-native\.[A-Za-z0-9]{6,}", path.name):
                    yield Candidate(path, owner, "native-temp")


def sizes(items):
    """Native du for the complete budget, without hashing all protected files."""
    result = {}
    for offset in range(0, len(items), 100):
        paths = [str(item.path) for item in items[offset:offset + 100]]
        scan = subprocess.run(["du", "-skx", *paths], capture_output=True, text=True)
        for line in scan.stdout.splitlines():
            blocks, sep, path = line.partition("\t")
            if sep and blocks.strip().isdigit():
                result[Path(path)] = int(blocks) * 1024
    return result


def merged_clean(root):
    environment = {**os.environ, "GIT_OPTIONAL_LOCKS": "0"}
    return (subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", "HEAD", "develop"],
                           env=environment, capture_output=True).returncode == 0 and
            not subprocess.check_output(["git", "-C", str(root), "status", "--porcelain",
                                         "--untracked-files=normal"], env=environment))


def activity():
    """Read-only process, active lease and queued admission checks."""
    from admission_state import lease_files
    from host_admission import alive, state_dir
    from macos_identity import DEVELOPMENT_TEMP
    from reclaim_worktree import BUILD_TOOLS, DAEMONS, GRADLE_CLIENTS, UID, processes
    rows = processes()
    builds = [p for p in rows.values() if p.uid == UID and
              (p.kind in BUILD_TOOLS | GRADLE_CLIENTS | DAEMONS or
               p.tool in {"rustc", "swiftc", "swift-frontend", "XCBBuildService", "Velune", "VeluneDev"})]
    build_pids = {str(p.pid) for p in builds}
    found = []
    # Include actual open files and mapped executables, including apps launched
    # from a signing copy rather than the working directory.
    output = subprocess.run(["lsof", "-nP", "-u", str(UID), "-Fpfn"], capture_output=True, text=True, timeout=30)
    if output.returncode not in (0, 1) or output.stderr:
        raise RuntimeError("无法完整读取打开文件")
    pid, fd = None, None
    for line in output.stdout.splitlines():
        if line.startswith("p"):
            pid = line[1:]
        elif line.startswith("f"):
            fd = line[1:]
        elif line.startswith("n/"):
            reason = "工作目录" if fd == "cwd" and pid in build_pids else "打开的路径"
            found.append((Path(line[1:]), f"PID {pid} {reason}"))
    for path in [*lease_files(state_dir()), *state_dir().glob("wait-*.json")]:
        try:
            entry = json.loads(path.read_text())
        except FileNotFoundError:
            continue
        if alive(entry["pid"]):
            kind = "等待准入租约" if path.name.startswith("wait-") else "在用准入租约"
            found.append((Path(entry["cwd"]), f"{kind} PID {entry['pid']}"))
    # A process with an unreported cwd can still reference a tree in its command.
    for proc in builds:
        found.append((proc.args, f"构建或实例 PID {proc.pid}"))
    # The signed runtime copy is keyed by scope, and may be outside the tree.
    # Keep its source tree when any process references that scope.
    runtime_root = DEVELOPMENT_TEMP / f"velune-macos-{UID}"
    for directory in runtime_root.glob("*"):
        receipt = directory / "instance.json"
        if receipt.is_file():
            try:
                entry = json.loads(receipt.read_text())
                if alive(entry["pid"]):
                    source = Path(entry["source"])
                    found.append((source, f"开发实例 PID {entry['pid']} 的源包"))
                    found.append((directory.name, f"开发实例 PID {entry['pid']} 的 scope"))
            except (OSError, ValueError, KeyError, TypeError):
                raise RuntimeError(f"开发实例记录无法验证：{receipt}") from None
    return found


def index_activity(snapshot):
    opened, owners, commands = {}, {}, []
    for path, reason in snapshot:
        if isinstance(path, str):
            commands.append((path, reason))
            continue
        for parent in (path, *path.parents):
            opened[parent] = reason
            if any(label in reason for label in ("工作目录", "准入租约", "源包", "运行实例", "活动构建")):
                owners[parent] = reason
    return opened, owners, commands


def active_reason(candidate, snapshot):
    from macos_identity import DEVELOPMENT_TEMP, worktree_scope
    from reclaim_worktree import mentions
    opened, owners, commands = snapshot
    scope = worktree_scope(candidate.owner)
    runtime = DEVELOPMENT_TEMP / f"velune-macos-{os.getuid()}" / scope
    return (owners.get(candidate.owner) or opened.get(candidate.path) or opened.get(runtime) or
            next((reason for path, reason in commands if mentions(path, candidate.owner) or
                  mentions(path, runtime) or path == scope), ""))


def lock_paths(candidate, primary=False):
    if candidate.kind == "native-temp":
        return []
    root = candidate.owner
    paths = [root / "build-output/build-state/locks" / (name + ".lock") for name in PLATFORMS]
    if candidate.kind == "cargo" or candidate.kind == "cold" and candidate.path.parent.name in {"debug", "release", "check"}:
        paths.extend(candidate.path.parent / name for name in CARGO_LOCKS)
    if candidate.kind == "swift" or candidate.kind == "cold" and root / ".build" in candidate.path.parents:
        paths.append(root / ".build/.lock")
    if primary:
        from build_gate import lock_path
        names = map(str.strip, local_setting("VELUNE_REINSTALL_LOCK_NAMES", root).split(","))
        locks = [root / ".git" / name for name in names if re.fullmatch(r"reinstall-[A-Za-z0-9_-]+\.lock", name)]
        paths.extend((lock_path().with_suffix(".priority.lock"), *locks))
    return paths


@contextlib.contextmanager
def guard(candidate, apply, primary=False):
    with contextlib.ExitStack() as stack:
        for path in lock_paths(candidate, primary):
            if path.resolve() != path:
                raise RuntimeError(f"锁路径包含链接：{path}")
            if not apply and not path.exists():
                continue
            lock = stack.enter_context(FileLock(path, blocking=False, create=apply))
            opened, current = os.fstat(lock.file.fileno()), path.lstat()
            if (opened.st_dev, opened.st_ino) != (current.st_dev, current.st_ino) or path.resolve() != path:
                raise RuntimeError(f"锁路径已改变：{path}")
        if not apply:
            stack.close()
        yield


def last_builds(roots):
    """The volume may not maintain atime; use actual admission completion records too."""
    from host_admission import log_dir
    times = {}
    registered = set(roots)
    try:
        with (log_dir() / "admission.jsonl").open() as records:
            for line in records:
                try:
                    row = json.loads(line)
                    cwd = Path(row["cwd"])
                    if not cwd.is_absolute():
                        continue
                    when = dt.datetime.fromisoformat(row["at"]).timestamp()
                    for root in (cwd, *cwd.parents):
                        if root in registered:
                            times[root] = max(times.get(root, 0), when)
                            break
                except (ValueError, KeyError, TypeError):
                    continue
    except FileNotFoundError:
        pass
    return times


def eligibility(candidate, info, snapshot, roots, current, last_used, merged, emergency, git_blocked):
    if info.reason:
        return info.reason
    if candidate.kind == "protected":
        return "混合用途、最终产物或依赖源码"
    if candidate.owner == current:
        return "本次构建工作树"
    if candidate.kind == "native-temp":
        if candidate.owner.name in {root.name for root in roots}:
            return "临时目录仍有工作树"
    reason = active_reason(candidate, snapshot)
    if reason:
        return "进程、租约或运行实例在用：" + reason
    if candidate.kind == "cold":
        if not merged or candidate.owner == roots[0]:
            return "成品或依赖检出仍有开发价值"
        age = COLD_AGE
        last_used = max(last_used, candidate.owner.stat().st_mtime)
    elif candidate.owner == roots[0]:
        age = PRIMARY_AGE
        last_used = 0
    else:
        age = 0 if emergency and merged else EMERGENCY_AGE if emergency else MERGED_AGE if merged else DEVELOPING_AGE
    if time.time() - max(info.modified, last_used) < age:
        if candidate.owner == roots[0]:
            return "主检出近期使用"
        if candidate.kind == "cold":
            return "成品或依赖检出未闲置三天"
        return "近期使用（已合并）" if merged else "近期使用（开发中）"
    if candidate.kind != "native-temp" and (candidate.owner not in roots or candidate.path in git_blocked):
        return "Git 已跟踪、未忽略或归属变化"
    return ""


def reclaim(roots, temp, budget, min_free, *, apply=False, current=None, repo=None, volume=None):
    device = volume.stat().st_dev if volume else None
    try:
        snapshot, used = index_activity(activity()), last_builds(roots)
        merged = {root for root in roots[1:] if merged_clean(root)}
        blocked = ""
    except (OSError, ValueError, TypeError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        snapshot, used, merged, git_blocked, blocked = ({}, {}, []), {}, set(), set(), f"无法核实归属：{error}"
    cold = set()
    for root in merged:
        with contextlib.suppress(OSError):
            if time.time() - max(used.get(root, 0), root.stat().st_mtime) >= COLD_AGE:
                cold.add(root)
    found = [item for root in roots for item in inventory(root, cold=root in cold)] + list(temp_candidates(temp, roots))
    measured = sizes(found)
    free = shutil.disk_usage(volume or temp).free
    emergency = free < min_free
    result = Result([], total_bytes=sum(measured.values()))
    total, need = result.total_bytes, max(0, result.total_bytes - budget, min_free - free)
    try:
        git_blocked = git_protection(found)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        blocked = f"无法核实 Git 归属：{error}"
        git_blocked = set()
    for candidate in found:
        amount = measured.get(candidate.path)
        try:
            modified = candidate.path.lstat().st_mtime
        except OSError:
            modified = time.time()
        result.items.append(Item(candidate, Inspection(amount or 0, modified, ""),
                                 blocked or ("用量无法核实" if amount is None else ""), amount or 0))
    # Checkouts borrow objects from .build/repositories, so the object store goes last.
    for item in sorted(result.items, key=lambda i: (i.candidate.owner not in merged,
                       i.candidate.path.match(".build/repositories"),
                       max(i.info.modified, used.get(i.candidate.owner, 0)), str(i.candidate.path))):
        candidate = item.candidate
        try:
            item.reason = item.reason or eligibility(candidate, item.info, snapshot, roots, current,
                            used.get(candidate.owner, 0), candidate.owner in merged, emergency, git_blocked)
            if item.reason:
                continue
            checkouts = candidate.path.with_name("checkouts")
            if candidate.path.match(".build/repositories") and checkouts.exists() and not any(
                    other.selected and other.candidate.path == checkouts for other in result.items):
                item.reason = "依赖检出仍引用此对象库"
                continue
            if need <= 0 and candidate.kind != "native-temp":
                item.reason = "预算内"
                continue
            if item.allocated < MIN_SIZE and not emergency and candidate.kind != "native-temp":
                item.reason = "小于 64 MiB，空间紧张时才回收"
                continue
            with guard(candidate, apply, candidate.owner == roots[0]):
                kind = "cold" if candidate.kind == "cold" else "cache"
                info = inspect_tree(candidate.path, identify=apply, kind=kind)
                item.reason = eligibility(candidate, info, snapshot, roots, current,
                                           used.get(candidate.owner, 0), candidate.owner in merged, emergency, git_blocked)
                if item.reason:
                    continue
                item.info = info
                info.size = min(info.size, item.allocated)
                if not info.size:
                    item.reason = "无独占块"
                    continue
                if apply:
                    if volume and (not os.path.ismount(volume) or volume.stat().st_dev != device
                                   or candidate.path.stat().st_dev != device):
                        raise RuntimeError("构建卷挂载或缓存所在卷已改变")
                    latest_roots = worktrees(repo) if repo else roots
                    latest = inspect_tree(candidate.path, kind=kind)
                    reason = eligibility(candidate, latest, index_activity(activity()), latest_roots, current,
                                         last_builds(latest_roots).get(candidate.owner, 0),
                                         candidate.owner in merged and merged_clean(candidate.owner), emergency,
                                         git_protection([candidate]))
                    if reason or latest.identity != info.identity:
                        raise RuntimeError(reason or "扫描后目录内容改变")
                    remove_tree(candidate.path, latest.identity, kind=kind)
                    result.removed_bytes += info.size
                    total -= info.size
                    need = max(0, total - budget, min_free - shutil.disk_usage(volume or temp).free)
                else:
                    need -= info.size
                item.selected = True
                result.selected_bytes += info.size
                item.reason = ("无主原生临时目录" if candidate.kind == "native-temp" else
                               "已合并且闲置三天的成品或依赖检出" if candidate.kind == "cold" else
                               "主检出闲置编译产物" if candidate.owner == roots[0] else
                               "已合并且干净，超过预算" if candidate.owner in merged else "开发中，超过预算")
        except (OSError, ValueError, TypeError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
            item.reason = f"锁忙或复核失败：{error}"
    return result


def print_result(result, *, summary_only=False, apply=False):
    from collections import defaultdict
    totals = defaultdict(int)
    for item in sorted(result.items, key=lambda item: (not item.selected, -item.info.size, str(item.candidate.path))):
        if item.selected or not summary_only:
            label = ("已回收" if apply else "可回收") if item.selected else "保留"
            print(f"{label}\t{(item.info.size if item.selected else item.allocated) / GIB:.3f} GiB\t{item.candidate.path}\t{item.reason}")
        if not item.selected:
            totals[item.reason.split("：", 1)[0]] += item.allocated
        elif item.allocated > item.info.size:
            totals["共享或无法确认独占块"] += item.allocated - item.info.size
    print(f"可回收总量（独占已分配块估计）：{result.selected_bytes / GIB:.3f} GiB")
    print(f"已回收（同口径）：{result.removed_bytes / GIB:.3f} GiB")
    print(f"全域用途占用（du）：{result.total_bytes / GIB:.3f} GiB")
    if any(item.reason == "用量无法核实" for item in result.items):
        print("部分目录用量未知，预算统计为已测下限。")
    for reason, size in sorted(totals.items(), key=lambda pair: -pair[1]):
        print(f"保留原因合计\t{size / GIB:.3f} GiB\t{reason}")
    print("du 包含共享块；回收按独占块估计，APFS clone 可能共享物理块。")


def invocation(repo, *, apply=False, current=None, budget=None, min_free=None):
    if budget is None:
        budget = configured_gib("VELUNE_BUILD_DISK_BUDGET_GIB", BUDGET)
    if min_free is None:
        min_free = configured_gib("VELUNE_BUILD_DISK_MIN_FREE_GIB", FREE_FLOOR)
    configured = local_setting(VOLUME_SETTING, repo)
    volume = Path(configured) if configured else None
    if volume is None or not volume.is_absolute() or not os.path.ismount(volume):
        raise RuntimeError("构建卷未挂载")
    roots = worktrees(repo)
    roots = [root for index, root in enumerate(roots) if index == 0 or volume in root.parents]
    temp = volume / "tmp/velune"
    if temp.resolve() != temp or not temp.is_dir():
        raise RuntimeError("临时数据路径无法验证")
    print(f"构建卷可用 {shutil.disk_usage(volume).free / GIB:.1f} GiB，"
          f"编译缓存预算 {budget / GIB:.1f} GiB，可用空间下限 {min_free / GIB:.1f} GiB")
    result = reclaim(roots, temp, budget, min_free, apply=apply, current=current, repo=repo, volume=volume)
    print_result(result, summary_only=current is not None, apply=apply)
    remaining = result.total_bytes - (
        result.removed_bytes if apply else result.selected_bytes)
    if remaining > budget:
        print(f"预算仍超出 {(remaining - budget) / GIB:.3f} GiB；因保护规则或未知内容无法继续回收。")
    if shutil.disk_usage(volume).free + (0 if apply else result.selected_bytes) < min_free:
        print("预计仍低于可用空间下限，请检查报告中保留的目录。")
    print("保留：所有工作树本身、源文件、开发 home、签名登记、配对、运行实例、回执、验收和未能识别的任务临时目录。")
    print("保留：mbx、共享依赖、共享原生和 bindgen 缓存由各自所有者的配额管理。")
    if current is None:
        for owner in sorted(temp.iterdir()):
            if not any(item.candidate.owner == owner for item in result.items):
                print(f"保留\t未判定\t{owner}\t任务数据或不明归属")
    return result


def configured_gib(name, default):
    value = float(local_setting(name) or default / GIB)
    if not 0 <= value <= 10000:
        raise ValueError(f"{name} 必须是有限非负数")
    return int(value * GIB)


def automatic(repo):
    configured = local_setting(VOLUME_SETTING, repo)
    volume = Path(configured) if configured else None
    if local_setting(SETTING, repo) != "1" or volume is None or not volume.is_absolute() or not os.path.ismount(volume):
        return
    from host_admission import state_dir
    stamp = state_dir() / "build-disk-last-scan"
    try:
        with FileLock(stamp.with_suffix(".lock"), blocking=False):
            floor = configured_gib("VELUNE_BUILD_DISK_MIN_FREE_GIB", FREE_FLOOR)
            interval = 3600 if shutil.disk_usage(volume).free < floor else 6 * 3600
            if stamp.exists() and time.time() - stamp.stat().st_mtime < interval:
                return
            subprocess.Popen(["/usr/sbin/taskpolicy", "-b", "nice", "-n", "10", sys.executable, "-B", __file__,
                              "--automatic-current", str(repo)], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
            stamp.touch()
    except (OSError, ValueError, RuntimeError) as error:
        print(f"磁盘自动回收跳过：{error}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description="预览构建卷可再生构建缓存")
    parser.add_argument("--automatic-current", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--apply", action="store_true", help="明确执行回收")
    parser.add_argument("--budget-gib", type=float, default=configured_gib("VELUNE_BUILD_DISK_BUDGET_GIB", BUDGET) / GIB)
    parser.add_argument("--min-free-gib", type=float, default=configured_gib("VELUNE_BUILD_DISK_MIN_FREE_GIB", FREE_FLOOR) / GIB)
    args = parser.parse_args()
    if not all(0 <= value <= 10000 for value in (args.budget_gib, args.min_free_gib)):
        parser.error("预算和可用空间下限必须是有限非负数")
    if args.automatic_current:
        if local_setting(SETTING, args.automatic_current) != "1":
            return
        from host_admission import log_dir, state_dir
        with FileLock(state_dir() / "build-disk-scan.lock", blocking=False):
            log_dir().mkdir(parents=True, exist_ok=True)
            log = log_dir() / "build-disk.log"
            if log.is_symlink() or log.exists() and not log.is_file():
                raise RuntimeError("自动回收日志路径不是普通文件")
            mode = "w" if log.exists() and log.stat().st_size >= LOG_LIMIT else "a"
            with log.open(mode, buffering=1) as output, contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                try:
                    invocation(args.automatic_current, apply=True, current=args.automatic_current)
                except (OSError, ValueError, RuntimeError) as error:
                    print(f"磁盘自动回收跳过：{error}", file=sys.stderr)
        return
    invocation(Path(__file__).resolve().parents[1], apply=args.apply,
               budget=int(args.budget_gib * GIB), min_free=int(args.min_free_gib * GIB))


if __name__ == "__main__":
    main()
