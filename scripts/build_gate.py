#!/usr/bin/env python3
"""The Mac Cage build entry shared by platform builds and Cargo."""

import os
import platform
import re
import shlex
import stat
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

CAGE = "/Applications/Cage.app/Contents/Resources/cage"
LOCKF = "/usr/bin/lockf"
SCRIPT = Path(__file__).resolve()


class Process(NamedTuple):
    parent: int
    executable: str
    command: str


def processes():
    # Darwin truncates non-final columns to the heading width even with -ww.
    output = subprocess.check_output(
        ["/bin/ps", "-axww", "-o", f"pid=,ppid=,comm={'x' * 128},command="], text=True, errors="replace")
    table = {}
    for line in output.splitlines()[1:]:
        columns = line.split(maxsplit=3)
        if len(columns) == 4:
            pid, ppid, executable, command = columns
            table[int(pid)] = Process(int(ppid), executable, command)
    return table


def ancestry(table, pid=None):
    pid = os.getpid() if pid is None else pid
    seen = set()
    while pid in table and pid not in seen:
        seen.add(pid)
        process = table[pid]
        yield process
        pid = process.parent


def current_ancestors():
    return tuple(ancestry(processes())) if platform.system() == "Darwin" else ()


def controlling_terminal():
    try:
        os.close(os.open("/dev/tty", os.O_RDONLY | os.O_NOCTTY))
        return True
    except OSError:
        return False


def enabled(ancestors, terminal=None):
    """Agents (Cage, Codex app, detached background scripts) have no controlling
    terminal or descend from Cage; a user's terminal has one. rust-analyzer is the
    IDE that runs Cargo by itself, so its checks never queue."""
    ancestors = tuple(ancestors)
    if not ancestors or any(Path(process.executable).name == "rust-analyzer" for process in ancestors):
        return False
    if any(process.executable == CAGE for process in ancestors):
        return True
    return not (controlling_terminal() if terminal is None else terminal)


BANNED = 75


def agent_build_banned(label):
    """Ask the same script the installed cargo, Swift and Gradle entries ask; it prints the reason."""
    if platform.system() != "Darwin" or os.environ.get("VELUNE_ADMISSION_DIR"):
        return False  # isolated admission fixtures run stand-in commands
    ban = SCRIPT.with_name("local-build-ban")
    return ban.is_file() and subprocess.run([sys.executable, "-B", str(ban), label]).returncode == BANNED


def lock_path():
    if path := os.environ.get("VELUNE_BUILD_LOCK_PATH"):
        path = Path(path)
        if not path.is_absolute():
            raise ValueError("VELUNE_BUILD_LOCK_PATH 不是绝对路径")
        return path.parent.resolve() / path.name
    directory = subprocess.check_output(["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"], text=True).strip()
    if not os.path.isabs(directory):
        raise ValueError("DARWIN_USER_TEMP_DIR 不是绝对路径")
    return Path(directory).resolve() / "agent-build.lock"


def locks_path(process, path):
    if process.executable != LOCKF:
        return False
    # ps flattens argv. The canonical Darwin temp path has no spaces. Match
    # the lock operand, so mentioning the path in the wrapped command is insufficient.
    for word in process.command.split()[1:]:
        if word.startswith("-") or word.isdecimal():
            continue
        return word.startswith("/") and Path(word).resolve() == path
    return False


def fields(command):
    try:
        return shlex.split(command)
    except ValueError:
        return command.split()


def worktree(pid):
    cwd = subprocess.run(["/usr/sbin/lsof", "-a", "-p", str(pid), "-d", "cwd", "-Fn"], capture_output=True, text=True)
    directory = next((line[1:] for line in cwd.stdout.splitlines() if line.startswith("n")), None)
    if directory is None:
        return None
    result = subprocess.run(["git", "-C", directory, "rev-parse", "--show-toplevel"], capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else directory


def lock_waiters(path, table):
    # lockf 取到锁后才派生子进程。只报告正在等的进程，不从 PID 猜测内核唤醒顺序。
    parents = {process.parent for process in table.values()}
    for pid, process in table.items():
        if pid not in parents and locks_path(process, path):
            yield pid, worktree(pid) or "工作树未知"


def holder(path, table=None):
    if table is None:
        table = processes()
    for pid, process in table.items():
        if not locks_path(process, path):
            continue
        for child_pid, child in table.items():
            if child.parent != pid:
                continue
            arguments = fields(child.command)
            # A lane holder can still be waiting for the global lock. Show
            # the queued build from its wrapper's arguments.
            if child.executable == LOCKF and arguments[1:2] == ["-k"]:
                arguments = arguments[3:]
            if "--" in arguments and Path(arguments[0]).name.startswith("python"):
                delimiter = arguments.index("--")
                if any(Path(arg).name in ("build_gate.py", "host_admission.py") for arg in arguments[:delimiter]):
                    arguments = arguments[delimiter + 1:]
            root = worktree(child_pid)
            summary = [Path(arguments[0] if arguments else child.executable).name]
            summary.extend(Path(arg).name for arg in arguments[1:4]
                           if re.fullmatch(r"(?:[\w./-]+/)?[\w.-]+\.(?:sh|py)|run|build|check|test|nextest|clippy|rustc|bench|doc", arg))
            return pid, " ".join(summary), root or "工作树未知"
    return None, "持有者未知", "工作树未知"


def try_shared_lock(path):
    """Only the admission supervisor owns this fd. Never pass it to a child."""
    import fcntl

    fd = os.open(path, os.O_RDONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError(f"构建锁不是普通文件：{path}")
        fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        return fd
    except BlockingIOError:
        os.close(fd)
        return None
    except BaseException:
        os.close(fd)
        raise


def legacy_priority_pending(path):
    """During rollout an old entry may still hold its priority door."""
    door = path.with_suffix(".priority.lock")
    if not door.exists():
        return False
    fd = try_shared_lock(door)
    if fd is None:
        return True
    os.close(fd)
    return False


def admit(command, label=None, cost=None, memory_only=False, force_gate=False):
    if not command:
        raise ValueError("构建闸门需要一条命令")
    args = ["run"]
    if label:
        args += ["--label", label]
    if cost is not None:
        args += ["--cost", str(cost)]
    if memory_only:
        args += ["--memory-only"]
    if force_gate:
        args += ["--force-gate"]
    return [sys.executable, "-B", str(SCRIPT.with_name("host_admission.py")), *args, "--", *command]


if __name__ == "__main__":
    try:
        if sys.argv[1:2] == ["--agent-build"]:
            command = sys.argv[2:]
            if os.environ.get("VELUNE_ADMISSION_LEASE") or platform.system() != "Darwin":
                os.execvp(command[0], command)
            if Path(command[0]).resolve() == SCRIPT.with_name("admit"):
                launcher = [sys.executable, "-B", str(SCRIPT.with_name("host_admission.py")),
                            "run", "--force-gate", *command[1:]]
            else:
                launcher = admit(command, force_gate=True)
            os.execv(launcher[0], launcher)
        if len(sys.argv) < 3:
            raise ValueError("用法：build_gate.py <原 Cargo 路径> <Cargo 参数>")
        command = sys.argv[1:]
        if enabled(current_ancestors()) and not os.environ.get("VELUNE_ADMISSION_LEASE"):
            command = admit(command)
        os.execvp(command[0], command)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"build-gate: {error}")
