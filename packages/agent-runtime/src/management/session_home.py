"""One process invocation, on the machine running the agent. No connection state."""
import base64
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile

CODEX = "codex-0.166"
CLAUDE = "claude-code-2.1"
DEVIN = "devin-acp"
DSH = "dsh-acp-0.2"
HISTORY = ("sessions", "archived_sessions")
STATE = {
    CODEX: (*HISTORY, "memories", "log", "shell_snapshots", "thread-writer-locks", "cache", ".tmp"),
    CLAUDE: ("projects", "sessions", "todos", "plans", "tasks", "session-env", "cache"),
    DSH: ("sessions",),
    DEVIN: (),
}


def take(count):
    # Do not let a buffered reader swallow the first RPC frame.
    data = bytearray()
    while len(data) < count:
        chunk = os.read(0, min(count - len(data), 65536))
        if not chunk:
            raise EOFError("incomplete launch input")
        data.extend(chunk)
    return data


def private_directory(path):
    path.mkdir(mode=0o700, exist_ok=True, parents=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or (os.name == "posix" and
            (info.st_uid != os.geteuid() or info.st_mode & 0o077)):
        raise ValueError("invalid execution directory")


@contextlib.contextmanager
def lock(directory, blocking=True):
    if os.name == "posix":
        import fcntl
        fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | (0 if blocking else fcntl.LOCK_NB))
            yield fd
        finally:
            os.close(fd)
    else:
        import msvcrt
        with (directory / ".lock").open("a+b") as f:
            try:
                msvcrt.locking(f.fileno(), msvcrt.LK_LOCK if blocking else msvcrt.LK_NBLCK, 1)
            except OSError as e:
                raise BlockingIOError from e
            yield None


def clear(root):
    # Codex stores absolute rollout names. Preserve just their stable routes.
    for child in root.iterdir():
        if os.name == "nt" and child.name == ".lock":
            continue
        if child.name == "agent" and root.name.startswith("codex-") and stat.S_ISDIR(child.lstat().st_mode):
            for entry in child.iterdir():
                if entry.name not in HISTORY or not entry.is_symlink():
                    remove(entry)
            if not any(child.iterdir()):
                child.rmdir()
        else:
            remove(child)
    # Keep no per-launch directory on Unix unless a history route needs it.
    if os.name == "posix" and not any(root.iterdir()):
        root.rmdir()


def remove(path):
    if stat.S_ISDIR(path.lstat().st_mode):
        shutil.rmtree(path)
    else:
        path.unlink()


@contextlib.contextmanager
def invocation(parent, identity):
    # Lock ownership dies with the process, including across SSH loss and PID
    # reuse. Serialize allocation and reaping only, never two running agents.
    pool = parent / "execution-homes-v1"
    private_directory(pool)
    with contextlib.ExitStack() as owner:
        with lock(pool):
            for path in pool.iterdir():
                if not re.fullmatch(r"(?:codex-[0-9a-f]{20}|run)-[0-9]+", path.name):
                    continue
                private_directory(path)
                try:
                    with lock(path, False):
                        clear(path)
                except BlockingIOError:
                    continue
            for index in range(1024):
                root = pool / f"{identity}-{index}"
                private_directory(root)
                try:
                    fd = owner.enter_context(lock(root, False))
                    break
                except BlockingIOError:
                    continue
            else:
                raise RuntimeError("too many concurrent launches")
        try:
            yield root, fd
        finally:
            with lock(pool):
                clear(root)


def relative(name):
    if any(p in ("", ".", "..") or "\\" in p or ":" in p for p in name.split("/")):
        raise ValueError("invalid resource name")
    return Path(name)


def write(base, entry):
    name, encoded, executable = entry
    path = base / relative(name)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("xb") as f:
        f.write(base64.b64decode(encoded, validate=True))
    if executable:
        path.chmod(0o700)


def read(path, default):
    try:
        return path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return default


def render(plan, root, agent, source):
    for entry in plan["extra"]:
        write(root, entry)
    for entry in plan["files"]:
        write(root if entry[0].startswith("user/.devin/rules/") else agent, entry)
    if plan["instructions"]:
        text = [read(source / "AGENTS.md", ""), *plan["instructions"]]
        (agent / "AGENTS.md").write_text("\n\n".join(filter(None, text)), encoding="utf-8")
    if plan["hooks"]:
        name = "config.json" if plan["kind"] == DEVIN else "hooks.json"
        settings = json.loads(read(source / name, "{}"))
        hooks = settings.setdefault("hooks", {})
        for event, groups in plan["hooks"].items():
            existing = hooks.setdefault(event, [])
            for group in groups:
                if group not in existing:
                    existing.append(group)
        (agent / name).write_text(json.dumps(settings, ensure_ascii=False), encoding="utf-8")


def link_rest(base, view, backing=None):
    if base.exists():
        for entry in base.iterdir():
            dst = view / entry.name
            if not os.path.lexists(dst) and entry not in view.parents:
                dst.symlink_to((backing or base) / entry.name, target_is_directory=entry.is_dir())


def private_mounts(pairs):
    # Runs in the single-threaded launcher's fork, never in the parent.
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    uid, gid = os.getuid(), os.getgid()
    if libc.unshare(0x00020000):  # CLONE_NEWNS
        if libc.unshare(0x10000000 | 0x00020000):  # CLONE_NEWUSER
            raise OSError(ctypes.get_errno())
        Path("/proc/self/uid_map").write_text(f"{uid} {uid} 1\n")
        Path("/proc/self/setgroups").write_text("deny\n")
        Path("/proc/self/gid_map").write_text(f"{gid} {gid} 1\n")
    if libc.mount(None, b"/", None, 16384 | (1 << 18), None):  # MS_REC | MS_PRIVATE
        raise OSError(ctypes.get_errno())
    for original, target in pairs:
        if libc.mount(os.fsencode(original), os.fsencode(target), None, 4096, None):  # MS_BIND
            raise OSError(ctypes.get_errno())


def mounted(root, entries, spawn):
    # Bind existing leaves only. Missing targets must not leave placeholders
    # in the real home. Alias the originals before covering a merged folder.
    if sys.platform != "linux" or not entries:
        return None
    pairs = []
    for i, (target, view) in enumerate(entries):
        if (not target.exists() or target.is_symlink() or target.is_dir() != view.is_dir()
                or not (target.is_dir() or target.is_file()) or target.resolve() in root.resolve().parents):
            return None
        if view.is_dir():
            alias = root / f"base-{i}"
            alias.mkdir()
            pairs.append((target, alias))
        pairs.append((view, target))
    for i, (target, view) in enumerate(entries):
        if view.is_dir():
            link_rest(target, view, root / f"base-{i}")
    try:
        return spawn(preexec_fn=lambda: private_mounts(pairs))
    except subprocess.SubprocessError:
        # preexec failed, so exec has not run. Discard the namespace-only
        # links and rebuild with ordinary paths for the portable projection.
        for _, view in entries:
            if view.is_dir():
                for item in view.iterdir():
                    if item.is_symlink():
                        item.unlink()
        return None


def project(kind, root, agent, source, entries, env):
    for target, view in entries:
        if view.is_dir():
            link_rest(target, view)
    for name in STATE[kind]:
        (source / name).mkdir(exist_ok=True)
    if kind == CODEX:
        env["CODEX_HOME"] = str(agent)
        env.setdefault("CODEX_SQLITE_HOME", str(source))
        for name in ("history.jsonl", "session_index.jsonl", "installation_id", *HISTORY):
            path = agent / name
            if not os.path.lexists(path):
                path.symlink_to(source / name, target_is_directory=name in HISTORY)
            elif not path.is_symlink() or os.readlink(path) != str(source / name):
                raise ValueError("invalid history route")
    elif kind == CLAUDE:
        env["CLAUDE_CONFIG_DIR"] = str(agent)
    elif kind == DSH:
        env["DSH_HOME"] = str(agent)
    elif kind == DEVIN:
        env["XDG_CONFIG_HOME"] = str(agent.parent)
        link_rest(source.parent, agent.parent)
        user = root / "user"
        if user.exists():
            home = Path.home()
            (user / ".config").symlink_to(agent.parent, target_is_directory=True)
            for name in (".local", ".cache"):
                (home / name).mkdir(exist_ok=True)
                (user / name).symlink_to(home / name, target_is_directory=True)
            link_rest(home / ".devin", user / ".devin")
            link_rest(home, user)
            env["HOME"] = str(user)
    link_rest(source, agent)


def credential(path):
    try:
        info = path.lstat()
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                or info.st_nlink != 1 or info.st_size > 1024 * 1024):
            return None
        with open(path, "rb", opener=lambda p, flags: os.open(p, flags | os.O_NOFOLLOW)) as f:
            if not os.path.samestat(info, os.fstat(f.fileno())):
                return None
            data = f.read()
        value = json.loads(data)
        if not isinstance(value, dict):
            return None
        if path.name == "auth.json":
            tokens = value.get("tokens")
            if not isinstance(tokens, dict) or not tokens.get("access_token"):
                return None
            account = tokens.get("account_id")
        else:
            tokens = value.get("claudeAiOauth")
            if not isinstance(tokens, dict) or not tokens.get("accessToken"):
                return None
            account = tokens.get("accountUuid")
        return (info.st_ino, info.st_ctime_ns, data, account)
    except (OSError, ValueError):
        pass
    return None


@contextlib.contextmanager
def refresh(kind, source, agent):
    # Some CLIs rename a fresh token over the symlink. Never sync arbitrary
    # settings, undo a logout, or overwrite another invocation's refresh.
    name = {CODEX: "auth.json", CLAUDE: ".credentials.json"}.get(kind)
    if not name or os.name != "posix":
        yield
        return
    native, candidate = source / name, agent / name
    before = credential(native)
    try:
        yield
    finally:
        if before and not candidate.is_symlink():
            changed = credential(candidate)
            if changed and changed[3] == before[3] and changed[2] != before[2]:
                with lock(source):
                    with tempfile.NamedTemporaryFile(dir=source, delete=False) as f:
                        tmp = Path(f.name)
                        try:
                            f.write(changed[2])
                            f.flush()
                            os.fsync(f.fileno())
                            if credential(native) == before:
                                os.replace(tmp, native)
                            else:
                                print("Velune: native credentials changed, kept newer state", file=sys.stderr)
                        finally:
                            tmp.unlink(missing_ok=True)


def execute(plan, root, fd, mask):
    argv = sys.argv[1:]
    for flag, name in plan["args"]:
        argv.extend((flag, str(root / relative(name))))
    env = os.environ.copy()
    kind = plan["kind"]
    agent = root / ("xdg/devin" if kind == DEVIN else "agent")
    source = Path(plan["source"]) if plan["source"] else None
    if source:
        agent.mkdir(parents=True, exist_ok=True)
        source.mkdir(parents=True, exist_ok=True)
    render(plan, root, agent, source)

    def spawn(**kwargs):
        if fd is not None:
            kwargs.update(pass_fds=(fd,), umask=mask)
        return subprocess.Popen(argv, env=env, **kwargs)

    if not source:
        return spawn().wait()
    if kind == DEVIN:
        env["XDG_CONFIG_HOME"] = str(source.parent)
    entries = [(source / p.name, p) for p in agent.iterdir() if not p.is_symlink()]
    rules = root / "user/.devin/rules"
    if rules.exists():
        entries.append((Path.home() / ".devin/rules", rules))
    child = mounted(root, entries, spawn)
    if child:
        return child.wait()
    project(kind, root, agent, source, entries, env)
    with refresh(kind, source, agent):
        return spawn().wait()


def main():
    plan = json.loads(take(int.from_bytes(take(8), "big")))
    parent = Path(plan["projection"])
    source = Path(plan["source"]) if plan["source"] else None
    if not parent.is_absolute() or (source and not source.is_absolute()):
        raise ValueError("expected absolute paths")
    identity = "run"
    if plan["kind"] == CODEX and source:
        identity = "codex-" + hashlib.sha256(os.fsencode(source.resolve())).hexdigest()[:20]
    mask = os.umask(0o077)
    # The process group receives termination together. Wait for the agent,
    # then release its files. Caught handlers reset to default at exec.
    if os.name == "posix":
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, lambda *_: None)
    with invocation(parent, identity) as (root, fd):
        code = execute(plan, root, fd, mask)
    sys.exit(code if code >= 0 else 128 - code)


main()
