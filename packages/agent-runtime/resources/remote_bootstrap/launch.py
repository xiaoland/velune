import json
import os
import sys
import tempfile
import signal
import shutil
import socket
import subprocess
import select
import selectors
import time
import ctypes
import errno
import base64
import fcntl
import re
import stat
import uuid


class DarwinSiginfo(ctypes.Structure):
    _fields_ = [(name, ctypes.c_int) for name in
                ("si_signo", "si_errno", "si_code", "si_pid")] + [
        ("si_uid", ctypes.c_uint), ("si_status", ctypes.c_int),
        ("si_addr", ctypes.c_void_p), ("si_value", ctypes.c_void_p),
        ("si_band", ctypes.c_long), ("reserved", ctypes.c_ulong * 7)]


def child_exited(child):
    if hasattr(os, "waitid"):
        return os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None
    if sys.platform != "darwin":
        raise RuntimeError("non-reaping child observation unavailable")
    status = DarwinSiginfo()
    libc = ctypes.CDLL(None, use_errno=True)
    waitid = libc.waitid
    waitid.argtypes = [ctypes.c_uint, ctypes.c_uint, ctypes.POINTER(DarwinSiginfo), ctypes.c_int]
    waitid.restype = ctypes.c_int
    while waitid(os.P_PID, child.pid, ctypes.byref(status), os.WEXITED | os.WNOHANG | os.WNOWAIT):
        code = ctypes.get_errno()
        if code != errno.EINTR:
            raise OSError(code, "waitid failed")
    return status.si_pid != 0


def receive():
    header = bytearray()
    while True:
        byte = os.read(0, 1)
        if not byte or len(header) > 12:
            raise ValueError("invalid request length")
        if byte == b"\n":
            break
        header.extend(byte)
    remaining = int(header)
    if remaining < 0:
        raise ValueError("invalid request length")
    chunks = []
    while remaining:
        chunk = os.read(0, min(remaining, 65536))
        if not chunk:
            raise ValueError("incomplete request")
        chunks.append(chunk)
        remaining -= len(chunk)
    return json.loads(b"".join(chunks))


def absolute(value):
    if not isinstance(value, str) or not os.path.isabs(value):
        raise ValueError("absolute path required")
    share = os.environ.get("VELUNE_CAGE_SHARE")
    if share and not os.path.ismount(share):
        share = os.path.normpath(share)
        normalized = os.path.normpath(value)
        resolved_share = os.path.realpath(share)
        if (os.path.commonpath((normalized, share)) == share
                or os.path.commonpath((os.path.realpath(value), resolved_share)) == resolved_share):
            sys.exit("Cage: share.required")
    return value


def write_file(path, content, *, durable=True):
    path = absolute(path)
    parent = os.path.dirname(path)
    os.makedirs(parent, mode=0o700, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".velune-", dir=parent)
    try:
        with os.fdopen(fd, "wb") as file:
            file.write(bytes.fromhex(content))
            if durable:
                file.flush()
                os.fsync(file.fileno())
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def path_metadata(path, directory):
    import stat
    try:
        metadata = os.stat(absolute(path))
    except FileNotFoundError:
        return False
    return not directory or stat.S_ISDIR(metadata.st_mode)


def executable_stamp(path, *, distinguish_permissions=False):
    try:
        metadata = os.stat(absolute(path))
    except (FileNotFoundError, NotADirectoryError):
        return None
    except PermissionError:
        if distinguish_permissions:
            raise
        return None
    if not stat.S_ISREG(metadata.st_mode):
        return None
    return {"path": path, "device": metadata.st_dev, "inode": metadata.st_ino,
            "size": metadata.st_size, "modified_ns": metadata.st_mtime_ns}


def lookup_launch_commands(commands, environment):
    if not all(re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", name) for name in commands):
        raise ValueError("invalid executable command")
    search = environment.copy()
    search["PATH"] = os.pathsep.join(
        path for path in environment.get("PATH", "").split(os.pathsep) if os.path.isabs(path))
    output = subprocess.check_output(
        ["/bin/sh", "-c", 'for name do printf "%s\\0" "$(command -v "$name")"; done', "velune", *commands],
        env=search)
    return dict(zip(commands, (os.fsdecode(path) for path in output.split(b"\0"))))


def launch_executable_stamps(paths, references):
    files = {}
    for name, path in paths.items():
        if os.path.isabs(path) and os.access(path, os.X_OK):
            if file := executable_stamp(path):
                files[name] = file
    for name, path in references.items():
        if file := executable_stamp(path):
            files[name] = file
    return files


def confirm_launch_node(files, observed_node, environment):
    node = files.get("node")
    if not node or node == observed_node:
        return None
    try:
        result = subprocess.run([node["path"], "--version"], env=environment, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=3, check=True)
    except (OSError, subprocess.SubprocessError):
        return ""
    return result.stdout.decode("utf-8", errors="replace")


def observe_executable_health(request):
    probe = request["health"]
    environment, _ = launch_options(request)
    entries = probe["entries"]
    files, missing = {}, {}
    reply = {"files": files, "missing": missing}

    def stage(phase, budget_ms, work):
        started = time.monotonic()
        try:
            return work()
        except TimeoutError:
            code = "timeout"
        except (OSError, ValueError, subprocess.SubprocessError):
            code = "probe_failed"
        reply["failed"] = {"phase": phase, "code": code,
                           "elapsed_ms": round((time.monotonic() - started) * 1000),
                           "budget_ms": budget_ms}
        return None

    def resolve():
        def expired(_signal, _frame):
            raise TimeoutError("executable resolution deadline")
        previous = signal.signal(signal.SIGALRM, expired)
        try:
            signal.setitimer(signal.ITIMER_REAL, probe["resolution_ms"] / 1000)
            commands = [entry["command"] for entry in entries.values() if entry["command"]]
            paths = lookup_launch_commands(commands, environment) if commands else {}
            for name, entry in entries.items():
                path = paths.get(entry["command"]) if entry["command"] else entry["path"]
                try:
                    file = (executable_stamp(path, distinguish_permissions=True)
                            if path and os.path.isabs(path) else None)
                except PermissionError:
                    missing[name] = "not_executable"
                    continue
                if not file:
                    missing[name] = "missing"
                elif not entry["script"] and not os.access(path, os.X_OK):
                    missing[name] = "not_executable"
                else:
                    files[name] = file
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)

    stage("executable_resolution", probe["resolution_ms"], resolve)
    if reply.get("failed") or missing:
        return reply

    def version(phase, argv, stdin=None):
        def run():
            output = run_command({**request, "argv": argv, "cwd": os.getcwd(), "stdin": stdin,
                                  "roots": None, "watch_transport": False,
                                  "timeout_ms": probe["version_ms"], "output_limit": 4096})
            if output.get("timed_out"):
                raise TimeoutError("version command deadline")
            if output.get("exit_code") != 0 or output["truncated"]:
                raise ValueError("version command failed")
            return base64.b64decode(output["stdout"]).decode("utf-8", errors="replace")
        return stage(phase, probe["version_ms"], run)

    node = files["node"]["path"] if "node" in files else None
    if node:
        reply["node_version"] = version("node_version", [node, "--version"])
    family = probe["family"]
    if reply.get("failed") or family in ("cohub", "acp", "devin"):
        return reply
    binary = files["binary"]["path"]
    if family == "pi":
        value = version("pi_installation", [node, "--input-type=module", "-", binary],
                        probe["pi_resolver"])
        if value is None:
            return reply
        try:
            installation = json.loads(value)
            binary = installation.get("binary")
        except (ValueError, AttributeError):
            installation, binary = {}, None
        reply["pi_installation"] = installation
        if not binary:
            return reply
    argv = [node, binary] if entries["binary"]["script"] else [binary]
    reply["binary_version"] = version("binary_version", argv + ["--version"])
    return reply


def prepare_executables(request):
    if "health" in request:
        return observe_executable_health(request)
    environment, cwd = launch_options(request)
    if cwd is not None and not path_metadata(cwd, True):
        return {"directory_available": False, "files": {}, "node_version": None}
    commands = request["commands"]
    paths = lookup_launch_commands(commands, environment) if commands else {}
    files = launch_executable_stamps(paths, request["references"])
    node_version = (confirm_launch_node(files, request["observed_node"], environment)
                    if request["confirm_node"] else None)
    reply = {"directory_available": True, "files": files, "node_version": node_version}
    if request.get("observe_default_resources"):
        reply["default_resources"] = default_resources_dir()
    return reply


def directory_creatable_or_writable(path):
    if os.path.lexists(path):
        return os.path.isdir(path) and os.access(path, os.W_OK | os.X_OK)
    current = os.path.dirname(path)
    while True:
        if os.path.lexists(current):
            return os.path.isdir(current) and os.access(current, os.W_OK | os.X_OK)
        parent = os.path.dirname(current)
        if parent == current:
            return False
        current = parent


def default_resources_dir():
    home = os.environ.get("HOME") or os.path.expanduser("~")
    if not isinstance(home, str) or not os.path.isabs(home):
        return {"path": None, "writable": False}
    normalized = os.path.normpath(home)
    if normalized == "/":
        return {"path": None, "writable": False}
    target = os.path.join(normalized, ".velune", "resources")
    return {"path": target, "writable": directory_creatable_or_writable(target)}


def signal_group(child, signum):
    try:
        os.killpg(child.pid, signum)
    except ProcessLookupError:
        return False
    except PermissionError:
        if sys.platform != "darwin" or not child_exited(child):
            raise
        members = subprocess.check_output(
            ["/bin/ps", "-ax", "-o", "pgid=", "-o", "stat="], text=True, timeout=2)
        group = str(child.pid)
        for row in members.splitlines():
            fields = row.split()
            if len(fields) == 2 and fields[0] == group and not fields[1].startswith("Z"):
                raise
        return False
    return True


def terminate_group(child):
    if signal_group(child, signal.SIGTERM):
        deadline = time.monotonic() + 1
        while not child_exited(child) and time.monotonic() < deadline:
            time.sleep(0.02)
        signal_group(child, signal.SIGKILL)
    child.wait()


def launch_options(request):
    inherited = request.get("inherit_environment")
    if inherited is None:
        environment = os.environ.copy()
    else:
        environment = {key: os.environ[key] for key in inherited if key in os.environ}
    for key, value in request["environment"].items():
        if value is None:
            environment.pop(key, None)
        else:
            environment[key] = value
    if environment.get("CLAUDE_CODE_SDK_READS_SESSION_STATE") == "1":
        environment.setdefault("BASH_DEFAULT_BACKGROUND_TIMEOUT_MS",
                               CLAUDE_WAKEUP_POLICY["background_timeout_ms"])
    if request.get("use_guest_default_claude_config"):
        from pathlib import PurePosixPath

        home = os.environ.get("HOME")
        config = environment.get("CLAUDE_CONFIG_DIR")
        if home and config and PurePosixPath(config) == PurePosixPath(home) / ".claude":
            environment.pop("CLAUDE_CONFIG_DIR")
    cwd = None if request["cwd"] is None else absolute(request["cwd"])
    if os.environ.get("VELUNE_CAGE_SHARE"):
        paths = (*request.get("argv", ())[:1], environment.get("CLAUDE_CONFIG_DIR"),
                 environment.get("CODEX_HOME"), environment.get("HOME"))
        for value in paths:
            if value and os.path.isabs(value):
                absolute(value)
        environment.pop("VELUNE_CAGE_SHARE", None)
    return environment, cwd


def launch(request):
    environment, cwd = launch_options(request)
    timeout_ms = request.get("timeout_ms", 15000)
    if type(timeout_ms) is not int or not 1 <= timeout_ms <= 60000:
        raise ValueError("invalid helper timeout")
    child = subprocess.Popen(request["argv"], env=environment, cwd=cwd,
                             stdin=subprocess.PIPE, start_new_session=True)
    interactive = request["interactive"]
    deadline = time.monotonic() + timeout_ms / 1000
    def disconnected(_signal, _frame):
        raise InterruptedError("SSH transport closed")
    signal.signal(signal.SIGHUP, disconnected)
    signal.signal(signal.SIGTERM, disconnected)
    input_open = True
    pending = bytearray()
    os.set_blocking(child.stdin.fileno(), False)
    try:
        while not child_exited(child):
            if not interactive and time.monotonic() >= deadline:
                raise TimeoutError("runtime helper exceeded its timeout")
            if not input_open and not pending:
                if not child.stdin.closed:
                    child.stdin.close()
                time.sleep(0.02)
                continue
            ready, writable, _ = select.select([0] if input_open else [], [child.stdin] if pending else [], [], 0.05)
            if ready:
                data = os.read(0, 65536)
                if not data:
                    input_open = False
                    if interactive:
                        child.stdin.close()
                        grace = time.monotonic() + 1
                        while not child_exited(child) and time.monotonic() < grace:
                            time.sleep(0.02)
                        break
                else:
                    pending.extend(data)
            if writable:
                try:
                    count = os.write(child.stdin.fileno(), pending)
                    del pending[:count]
                except BrokenPipeError:
                    pending.clear()
                    input_open = False
            if not input_open and not pending:
                child.stdin.close()
    finally:
        signal.signal(signal.SIGHUP, signal.SIG_IGN)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        terminate_group(child)
    return child.returncode


def run_command(request):
    environment, cwd = launch_options(request)
    timeout_ms = request["timeout_ms"]
    if type(timeout_ms) is not int or not 1 <= timeout_ms <= 300000:
        raise ValueError("invalid command timeout")
    deadline = time.monotonic() + timeout_ms / 1000
    cwd = os.path.realpath(cwd)
    roots = request["roots"]
    if not os.path.isdir(cwd) or (roots is not None and not any(
            os.path.commonpath((cwd, os.path.realpath(root))) == os.path.realpath(root)
            for root in roots)):
        return {"error": "invalid_path"}

    pending = memoryview((request["stdin"] or "").encode("utf-8"))
    try:
        child = subprocess.Popen(request["argv"], env=environment, cwd=cwd,
                                 stdin=subprocess.PIPE if pending else subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 start_new_session=True)
    except (OSError, ValueError):
        return {"error": "spawn"}

    def disconnected(_signal, _frame):
        raise InterruptedError("command transport closed")

    stdout_limit = request.get("output_limit", 256 * 1024)
    if type(stdout_limit) is not int or not 1 <= stdout_limit <= 16 * 1024 * 1024:
        raise ValueError("invalid command output limit")
    limits = {"stdout": stdout_limit, "stderr": 256 * 1024}
    output = {"stdout": bytearray(), "stderr": bytearray()}
    truncated = timed_out = False
    signal.signal(signal.SIGHUP, disconnected)
    signal.signal(signal.SIGTERM, disconnected)
    with selectors.DefaultSelector() as streams:
        def close(file):
            streams.unregister(file)
            file.close()

        def drain(file, name):
            nonlocal truncated
            data = os.read(file.fileno(), 65536)
            if not data:
                close(file)
                return
            remaining = limits[name] - len(output[name])
            output[name].extend(data[:remaining])
            truncated |= len(data) > remaining

        try:
            streams.register(child.stdout, selectors.EVENT_READ, "stdout")
            streams.register(child.stderr, selectors.EVENT_READ, "stderr")
            if request["watch_transport"]:
                streams.register(0, selectors.EVENT_READ, "transport")
            if child.stdin:
                os.set_blocking(child.stdin.fileno(), False)
                streams.register(child.stdin, selectors.EVENT_WRITE, None)
            while not child_exited(child):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    timed_out = True
                    break
                for key, _ in streams.select(min(remaining, 0.02)):
                    if key.data == "transport":
                        raise InterruptedError("command transport closed")
                    if key.data is not None:
                        drain(key.fileobj, key.data)
                    else:
                        try:
                            pending = pending[os.write(key.fd, pending):]
                        except BrokenPipeError:
                            pending = pending[:0]
                        if not pending:
                            close(key.fileobj)
        finally:
            signal.signal(signal.SIGHUP, signal.SIG_IGN)
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            try:
                signal_group(child, signal.SIGKILL)
            finally:
                child.wait()
            if child.stdin and not child.stdin.closed:
                close(child.stdin)
            if request["watch_transport"] and 0 in streams.get_map():
                streams.unregister(0)
        drain_deadline = time.monotonic() + 0.1
        while streams.get_map() and time.monotonic() < drain_deadline:
            ready = streams.select(0)
            if not ready:
                break
            for key, _ in ready:
                drain(key.fileobj, key.data)
    exit_code = 128 - child.returncode if child.returncode < 0 else child.returncode
    return {
        "exit_code": 124 if timed_out else exit_code,
        **{name: base64.b64encode(data).decode("ascii") for name, data in output.items()},
        "truncated": truncated,
        "timed_out": timed_out,
    }
