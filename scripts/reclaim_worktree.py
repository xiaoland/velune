#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import os
import re
import runpy
import signal
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path

import disk_footprint
from build_lock import FileLock
from host_admission import alive, state_dir
from macos_identity import inside

SCRIPTS = Path(__file__).resolve().parent
UID = os.getuid()
BUILD_TOOLS = {"cargo", "swift", "swift-build", "swift-run", "swift-test", "xcodebuild"}
GRADLE_CLIENTS = {"gradle", "gradlew", "GradleMain", "GradleWrapperMain", "GradleWorkerMain"}
DAEMONS = {"GradleDaemon", "KotlinCompileDaemon"}
JVM_MAIN = re.compile(
    r"(?:^|\s)(?:org\.gradle\.[\w.]+|worker\.org\.gradle\.[\w.]+|org\.jetbrains\.kotlin\.[\w.]+)"
    r"\.(GradleDaemon|GradleMain|GradleWrapperMain|GradleWorkerMain|KotlinCompileDaemon|K2JVMCompiler)(?=\s|$)"
)


@dataclass(frozen=True)
class Process:
    pid: int
    parent: int
    uid: int
    state: str
    started: str
    tool: str
    args: str

    @property
    def kind(self):
        if self.tool == "java" and (main := JVM_MAIN.search(self.args)):
            return main[1]
        if self.tool in {"sh", "bash", "zsh"} and re.match(
                r"\S+ (?:[^\s]*\/)?(gradlew|gradle)(?=\s|$)", self.args):
            return "gradlew"
        return self.tool


def processes():
    rows = subprocess.check_output(
        ["ps", "-Aww", "-o", "pid=,ppid=,uid=,state=,lstart=,ucomm=,args="], text=True
    )
    found = {}
    for row in rows.splitlines():
        fields = row.split(None, 10)
        if len(fields) == 11 and not fields[3].startswith("Z"):
            pid, parent, uid = map(int, fields[:3])
            found[pid] = Process(pid, parent, uid, fields[3], " ".join(fields[4:9]), *fields[9:])
    return found


def working_dirs(pids):
    if not pids:
        return {}
    output = subprocess.run(["lsof", "-nP", "-a", "-d", "cwd", "-p", ",".join(map(str, pids)), "-Fpn"],
                            capture_output=True, text=True, timeout=10)
    found, pid = {}, None
    for row in output.stdout.splitlines():
        if row.startswith("p"):
            pid = int(row[1:])
        if row.startswith("n/") and pid is not None:
            found[pid] = Path(row[1:]).resolve()
    return found


def mentions(args, path):
    return re.search(rf"(?:^|[\s=:\"']){re.escape(str(path))}(?=$|[/\s\"':])", args) is not None


def owns_path(path, workspace, protected):
    return inside(path, workspace) and not any(inside(path, other) for other in protected)


def has_session_child(pid, rows):
    for proc in rows.values():
        if not re.match(r"(codex|claude|acpsub)(?:$|[- ])", proc.tool, re.I):
            continue
        parent = proc.parent
        while parent > 1 and parent in rows:
            if parent == pid:
                return True
            parent = rows[parent].parent
    return False


def residual(proc, cwd, workspace, protected, rows):
    # A build with a live launcher can still be working in this checkout.
    if proc.uid != UID or proc.parent != 1 or proc.kind not in BUILD_TOOLS | GRADLE_CLIENTS:
        return False
    if cwd is None or has_session_child(proc.pid, rows):
        return False
    if any(inside(cwd, path) or mentions(proc.args, path) for path in protected):
        return False
    return inside(cwd, workspace) or mentions(proc.args, workspace)


def gradle_idle(log):
    try:
        with log.open("rb") as handle:
            handle.seek(max(0, handle.seek(0, os.SEEK_END) - 256 * 1024))
            events = re.findall(rb"DaemonRegistryUpdater\] Marking the daemon as (idle|busy),|"
                                rb"DefaultIncomingConnectionHandler\] Received command: (Build)\{", handle.read())
    except OSError:
        return False
    return bool(events) and events[-1][0] == b"idle"


def shared_daemons(rows):
    daemons = [proc for proc in rows.values() if proc.kind in DAEMONS]
    if any(proc.kind in GRADLE_CLIENTS | {"K2JVMCompiler"} for proc in rows.values()):
        return [], "检测到 Gradle 或 Kotlin 编译客户端"
    directories = working_dirs([proc.pid for proc in daemons if proc.kind == "GradleDaemon"])
    for proc in daemons:
        if proc.kind == "GradleDaemon" and (proc.pid not in directories or
                not gradle_idle(directories[proc.pid] / f"daemon-{proc.pid}.out.log")):
            return [], f"Gradle PID {proc.pid} 正忙或无法确认空闲"
    # An IDE can call Kotlin directly. Preserve daemons with connected clients.
    kotlin = [proc.pid for proc in daemons if proc.kind == "KotlinCompileDaemon"]
    if kotlin:
        connections = subprocess.run(
            ["lsof", "-nP", "-a", "-p", ",".join(map(str, kotlin)), "-iTCP", "-sTCP:ESTABLISHED"],
            capture_output=True, text=True, timeout=10)
        if connections.stdout or connections.stderr or connections.returncode not in (0, 1):
            return [], "Kotlin daemon 有连接或无法确认连接状态"
    return [proc for proc in daemons if proc.uid == UID and not has_session_child(proc.pid, rows)], None


def dead_leases(directory, workspace, protected):
    for path in sorted(directory.glob("lease-*.json")):
        try:
            if path.is_symlink():
                continue
            entry = json.loads(path.read_text())
            pid, cwd = entry["pid"], Path(entry["cwd"])
            if (type(pid) is int and pid > 1 and path.name == f"lease-{pid}.json" and cwd.is_absolute()
                    and owns_path(cwd.resolve(), workspace, protected) and not alive(pid)):
                yield path
        except (OSError, ValueError, TypeError, KeyError):
            continue


def terminate(proc, eligible):
    def same_process():
        current = processes().get(proc.pid)
        return current and (current.uid, current.started, current.tool, current.args) == (
            proc.uid, proc.started, proc.tool, proc.args)

    for sig in (signal.SIGTERM, signal.SIGKILL):
        if not same_process():
            return
        if not eligible(proc.pid) or not same_process():
            raise RuntimeError(f"PID {proc.pid} 的归属或空闲状态已变化")
        try:
            os.kill(proc.pid, sig)
        except ProcessLookupError:
            return
        for _ in range(20):
            time.sleep(0.1)
            if not same_process():
                return
    raise RuntimeError(f"PID {proc.pid} 仍在运行")


def reclaim(workspace, protected, apply):
    from remote_build import reclaim as reclaim_remote
    rows = processes()
    launcher = runpy.run_path(str(SCRIPTS / "macos-dev.py"))
    _, bundle, receipt_path = launcher["existing_paths"](workspace)
    scope = launcher["common"].worktree_scope(workspace)
    receipt = None
    errors = 0
    if receipt_path.is_file():
        try:
            if bundle.resolve() != bundle or bundle.resolve().is_relative_to(Path("/Applications")):
                raise ValueError("开发应用路径无效")
            context = launcher["validated_bundle"](bundle, scope)
            receipt = launcher["read_receipt"](receipt_path, scope, bundle, context)
        except (OSError, ValueError, RuntimeError) as error:
            print(f"开发实例记录无法验证：{error}")
            errors += 1
    if receipt and receipt["pid"] in rows:
        proc = rows[receipt["pid"]]
        if proc.uid == UID and (proc.args == receipt["executablePath"] or
                               proc.args.startswith(receipt["executablePath"] + " ")):
            print(f"开发实例 PID {proc.pid}")
            if apply:
                try:
                    if has_session_child(proc.pid, processes()):
                        raise RuntimeError(f"开发实例 PID {proc.pid} 仍持有 agent 会话")
                    launcher["stop"](workspace, expected=receipt)
                except (OSError, ValueError, RuntimeError) as error:
                    print(f"保留开发实例：{error}")
                    errors += 1
        else:
            print("开发实例记录与当前 PID 不符")
    else:
        print("无运行中的已登记开发实例")

    def orphan_builds(snapshot):
        candidates = [p for p in snapshot.values()
                      if p.uid == UID and p.parent == 1 and p.kind in BUILD_TOOLS | GRADLE_CLIENTS]
        directories = working_dirs([p.pid for p in candidates])
        return [p for p in candidates if residual(p, directories.get(p.pid), workspace, protected, snapshot)]

    builds = orphan_builds(rows)
    for proc in builds:
        print(f"残留构建 PID {proc.pid} {proc.kind}")
        if apply:
            terminate(proc, lambda pid: any(p.pid == pid for p in orphan_builds(processes())))
    if not builds:
        print("无归属本工作树的残留构建")

    directory = state_dir()
    leases = list(dead_leases(directory, workspace, protected))
    for path in leases:
        print(f"失效租约 {path.name}")
    if not leases:
        print("无归属本工作树的失效租约")
    if apply and leases:
        with FileLock(directory / "decide.lock"):
            for path in set(dead_leases(directory, workspace, protected)).intersection(leases):
                path.unlink(missing_ok=True)

    daemons, blocked = shared_daemons(processes())
    if blocked:
        print(f"保留共享 daemon：{blocked}")
    else:
        print("全机未发现运行中的 Gradle 构建。共享空闲 daemon："
              + (", ".join(f"{proc.kind} PID {proc.pid}" for proc in daemons) or "无"))
        if apply:
            for proc in daemons:
                terminate(proc, lambda pid: any(p.pid == pid for p in shared_daemons(processes())[0]))
                print(f"共享 daemon PID {proc.pid} 已退出")
    try:
        reclaim_remote(workspace, apply=apply)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"保留远端工作树：{error}")
        errors += 1
    return int(bool(errors))


def registered_worktrees(repo):
    records = subprocess.check_output(
        ["git", "-C", str(repo), "worktree", "list", "--porcelain", "-z"], text=True)
    return [Path(row.removeprefix("worktree ")).resolve()
            for row in records.split("\0") if row.startswith("worktree ")]


def main():
    parser = argparse.ArgumentParser(description="列出或回收 Velune 内置盘数据或链接工作树的开发资源")
    parser.add_argument("--build-disk", action="store_true", help="预览 WorkSSD 构建缓存预算")
    parser.add_argument("worktree", type=Path, nargs="?", help="链接工作树根目录，省略时扫描内置盘")
    parser.add_argument("--apply", action="store_true", help="执行回收，默认只列出")
    for option, default, label in (("--development-days", 30, "开发 home 天数"),
                                   ("--var-tmp-days", 7, "/private/var/tmp 天数"),
                                   ("--test-hours", 24, "$TMPDIR 测试遗留小时数")):
        parser.add_argument(option, type=disk_footprint.positive_number, default=default,
                            help=f"内置盘扫描的最短闲置时长：{label}（默认 %(default)s）")
    args = parser.parse_args()
    if args.build_disk:
        if args.worktree is not None:
            parser.error("--build-disk 扫描所有工作树，不接受单个工作树")
        from build_disk import invocation
        invocation(SCRIPTS.parent, apply=args.apply)
        return 0
    if args.worktree is None:
        return disk_footprint.reclaim(args)
    root = args.worktree.resolve()
    worktrees = registered_worktrees(SCRIPTS.parent)
    print(f"{'回收' if args.apply else '只列出'} {root}")
    if root == worktrees[0]:
        print("主检出受保护，跳过回收扫描")
        return 1 if args.apply else 0
    if root not in worktrees:
        parser.error("必须指定此 Velune 仓库的链接工作树根目录")
    protected = [path for path in worktrees if path != root]
    protected.extend([(Path.home() / ".velune").resolve(), Path("/Applications/Velune.app")])
    return reclaim(root, protected, args.apply)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        raise SystemExit(str(error))
