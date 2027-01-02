"""Inspect the holder of one already-observed Codex writer lock."""
import ctypes
import json
import os
import pathlib
import signal
import fcntl
import plistlib
import subprocess
import sys
import sqlite3
import hashlib
import time
from contextlib import closing


def run(*args, timeout=2):
    return subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL, timeout=timeout)


def executable(pid):
    if sys.platform == 'darwin':
        buffer = ctypes.create_string_buffer(4096)
        lib = ctypes.CDLL('/usr/lib/libproc.dylib')
        if lib.proc_pidpath(pid, buffer, len(buffer)) <= 0:
            raise ValueError('cannot identify executable')
        return os.fsdecode(buffer.value)
    return os.readlink(f'/proc/{pid}/exe')


def process_identity(pid):
    if sys.platform == 'darwin':
        lib = ctypes.CDLL('/usr/lib/libproc.dylib')
        buffer = ctypes.create_string_buffer(136)
        if lib.proc_pidinfo(pid, 3, 0, buffer, len(buffer)) != len(buffer):
            raise ValueError('cannot identify process start')
        import struct
        uid = struct.unpack_from('=I', buffer, 20)[0]
        parent = struct.unpack_from('=I', buffer, 16)[0]
        start = struct.unpack_from('=QQ', buffer, 120)
        return uid, parent, f'{start[0]}.{start[1]}', start[0] * 1000 + start[1] // 1000
    stat = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    uid = pathlib.Path(f'/proc/{pid}').stat().st_uid
    boot = pathlib.Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    # btime is whole-second; use a conservative lower bound.
    btime = next(int(line.split()[1]) for line in pathlib.Path("/proc/stat").read_text().splitlines() if line.startswith("btime "))
    started = btime * 1000 + int(stat[19]) * 1000 // os.sysconf("SC_CLK_TCK") - 1000
    return uid, int(stat[1]), f"{boot}:{stat[19]}", started


def velune_ancestor(pid):
    seen = set()
    while pid > 1 and pid not in seen:
        seen.add(pid)
        uid, parent, _, _ = process_identity(pid)
        if uid != os.getuid():
            return False
        name = pathlib.Path(executable(pid)).name.lower()
        if name.startswith('velune'):
            return True
        pid = parent
    return False


def is_socket(path):
    # A holder also opens system files this user may not stat.
    try:
        return path.is_socket()
    except OSError:
        return False


def application_name(binary, parent):
    bundle = next((path for path in reversed(pathlib.Path(binary).parents)
                   if path.suffix == ".app"), None)
    seen = set()
    while bundle is not None and parent > 1 and parent not in seen:
        seen.add(parent)
        try:
            uid, next_parent, _, _ = process_identity(parent)
            if uid != os.getuid():
                break
            if bundle in pathlib.Path(executable(parent)).parents:
                with open(bundle / "Contents/Info.plist", "rb") as file:
                    info = plistlib.load(file)
                return info.get("CFBundleDisplayName") or info.get("CFBundleName") or "Codex"
            parent = next_parent
        except (OSError, ValueError):
            break
    return "Codex"


def inspect(path, *, partial=False, deadline=None):
    # On macOS flock owners may lack an lsof lock marker. A single open
    # descriptor is necessary to attribute the held advisory lock.
    # The observation now has one attribution pass. Spend the existing budget
    # on that pass while retaining enough time to return partial evidence.
    first_timeout = 2 if deadline is None else min(3, deadline - time.monotonic())
    if first_timeout <= 0:
        return None
    pids = set(run('lsof', '-n', '-P', '-t', path, timeout=first_timeout).splitlines())
    if len(pids) != 1:
        return None
    pid = int(pids.pop())
    if pid <= 1 or pid == os.getpid():
        return None
    uid, parent, start, start_unix_ms = process_identity(pid)
    if uid != os.getuid() or velune_ancestor(parent):
        return None
    binary = executable(pid)
    if pathlib.Path(binary).name not in ('codex', 'codex-aarch64-apple-darwin', 'codex-x86_64-apple-darwin', 'codex-x86_64-unknown-linux-musl', 'codex-aarch64-unknown-linux-musl'):
        return None
    name = application_name(binary, parent)
    locks = []
    sockets = []
    databases = {"state_5.sqlite": set(), "queue_1.sqlite": set()}
    timed_out = False
    try:
        remaining = 2 if deadline is None else min(2, deadline - time.monotonic())
        if remaining <= 0:
            raise subprocess.TimeoutExpired('lsof', 0)
        fields = run('lsof', '-n', '-P', '-a', '-p', str(pid), '-Fn', timeout=remaining).splitlines()
    except (OSError, subprocess.SubprocessError) as error:
        if not partial:
            raise
        fields = []
        timed_out = isinstance(error, subprocess.TimeoutExpired)
    for field in fields:
        if field.startswith('n/'):
            candidate = pathlib.Path(field[1:])
            if candidate.parent.name == 'thread-writer-locks' and candidate.suffix == '.lock' and candidate.name != '.coordination.lock':
                if candidate.parent.resolve() == pathlib.Path(path).parent.resolve():
                    candidate = pathlib.Path(path).parent / candidate.name
                locks.append(str(candidate))
            elif candidate.name in databases:
                databases[candidate.name].add(str(candidate))
            elif is_socket(candidate):
                sockets.append(str(candidate))
    def database(name):
        paths = databases[name]
        return next(iter(paths)) if len(paths) == 1 else None
    owner = {'pid': pid, 'uid': uid, 'start': start, 'start_unix_ms': start_unix_ms,
            'binary': binary, 'name': name, 'sockets': sorted(set(sockets)),
            'locks': sorted(set(locks)), 'state_db': database("state_5.sqlite"),
            'queue_db': database("queue_1.sqlite")}
    return {"owner": owner, "timed_out": timed_out} if partial else owner


def open_read_only(path):
    if not path:
        raise ValueError("database unavailable")
    # Never create a missing shared-memory file merely to inspect a WAL.
    if pathlib.Path(path + "-wal").exists() and not pathlib.Path(path + "-shm").exists():
        raise ValueError("database shared memory unavailable")
    db = sqlite3.connect(pathlib.Path(path).as_uri() + "?mode=ro", uri=True, timeout=0.2)
    db.execute("PRAGMA query_only = ON")
    return db


ROLLOUT_BLOCK_BYTES = 256 * 1024
ROLLOUT_SCAN_BYTES = 16 * 1024 * 1024


def latest_boundary(file, size, deadline=None):
    """Return just the boundary fields; validate complete records backwards."""
    if not size:
        return ""
    file.seek(size - 1)
    if file.read(1) != b"\n":
        return ""
    position = size
    lower = max(0, size - ROLLOUT_SCAN_BYTES)
    carry = b""
    while position > lower:
        if deadline is not None and time.monotonic() >= deadline:
            return ""
        start = max(lower, position - ROLLOUT_BLOCK_BYTES)
        file.seek(start)
        block = file.read(position - start)
        if len(block) != position - start:
            return ""
        lines = (block + carry).split(b"\n")
        carry = lines.pop(0)
        position = start
        if position == 0:
            lines.insert(0, carry)
        for line in reversed(lines):
            if not line.strip():
                continue
            record = json.loads(line.decode("utf-8"))
            if not isinstance(record, dict):
                return ""
            if record.get("type") != "event_msg":
                continue
            payload = record.get("payload")
            if not isinstance(payload, dict):
                return ""
            if payload.get("type") in ("task_started", "turn_started", "task_complete", "turn_complete", "turn_aborted"):
                # Rust's shared turn parser decides the state, time and identity.
                compact = {key: record[key] for key in
                           ("type", "timestamp", "timestampUnixMs", "timestampMs", "createdAtMs", "uuid")
                           if key in record}
                compact["payload"] = {key: payload[key] for key in
                                      ("type", "turnId", "turn_id", "taskId", "task_id", "id") if key in payload}
                if isinstance(record.get("message"), dict) and "id" in record["message"]:
                    compact["message"] = {"id": record["message"]["id"]}
                text = json.dumps(compact) + "\n"
                return text if len(text) <= 65536 else ""
    return ""


def file_stamp(path, info):
    # Include ctime and device/inode to invalidate replacement or in-place writes,
    # even if the writer restores the original mtime and size.
    return hashlib.sha256(str((str(path), info.st_dev, info.st_ino, info.st_size,
                              info.st_mtime_ns, info.st_ctime_ns)).encode()).hexdigest()


def stat_fields(info):
    return [str(value) for value in (info.st_dev, info.st_ino, info.st_size,
                                    info.st_mtime_ns, info.st_ctime_ns)]


def stat_signature(path):
    try:
        return stat_fields(pathlib.Path(path).stat())
    except FileNotFoundError:
        return None


def watch_snapshot(paths):
    try:
        return {path: stat_signature(path) for path in paths}
    except OSError:
        return None


def disk_snapshot(owner, cache=None, deadline=None):
    """Read the locked threads only, without interpreting their turn state."""
    result = {}
    cache = cache or {}
    try:
        state = open_read_only(owner.get("state_db"))
        queue = open_read_only(owner.get("queue_db"))
    except (OSError, ValueError, sqlite3.Error):
        return result
    try:
        for lock in owner["locks"]:
            if deadline is not None and time.monotonic() >= deadline:
                break
            id = pathlib.Path(lock).stem
            try:
                row = state.execute("SELECT rollout_path FROM threads WHERE id = ? AND archived = 0", (id,)).fetchone()
                if row is None:
                    continue
                def pending():
                    return queue.execute("SELECT count(*) FROM queued_items WHERE thread_id = ?", (id,)).fetchone()[0]
                before = pending()
                path = pathlib.Path(row[0])
                with path.open("rb") as file:
                    info = os.fstat(file.fileno())
                    header = json.loads(file.readline(65536))
                    if header.get("type") != "session_meta" or header.get("payload", {}).get("id") != id:
                        continue
                    stamp = file_stamp(path, info)
                    previous = cache.get(id, {})
                    if previous.get("stamp") == stamp:
                        tail = previous["tail"]
                    else:
                        try:
                            tail = latest_boundary(file, info.st_size, deadline)
                        except (ValueError, TypeError):
                            tail = ""
                    if deadline is not None and time.monotonic() >= deadline:
                        break
                    after = os.fstat(file.fileno())
                    if file_stamp(path, after) != stamp or file_stamp(path, path.stat()) != stamp:
                        continue
                count = pending()
                if before != count:
                    continue
                fingerprint = hashlib.sha256((stamp + tail + str(count)).encode()).hexdigest()
                result[id] = {"tail": tail, "truncated": False, "stamp": stamp,
                              "pending": count, "fingerprint": fingerprint,
                              "path": str(path), "stat": stat_fields(info)}
            except (OSError, ValueError, TypeError, AttributeError, sqlite3.Error):
                continue
    finally:
        state.close()
        queue.close()
    return result


def watched_paths(owner):
    paths = set(owner["locks"])
    paths.update(str(pathlib.Path(path).parent) for path in owner["locks"])
    for db in (owner.get("state_db"), owner.get("queue_db")):
        if db:
            paths.update((db, db + "-wal"))
    return paths


def queue_snapshot(owner, thread):
    """Read native queue rows without starting an app-server."""
    started = time.monotonic()
    items = None
    status = "unavailable"
    try:
        with closing(open_read_only(owner.get("queue_db"))) as queue:
            rows = queue.execute("SELECT id, payload_json FROM queued_items WHERE thread_id = ? ORDER BY queue_order, id", (thread,)).fetchall()
            items = [{"id": id, "payload": json.loads(payload)} for id, payload in rows]
            status = "ok"
    except sqlite3.Error as error:
        if (getattr(error, "sqlite_errorcode", 0) & 255) in (getattr(sqlite3, "SQLITE_BUSY", 5), getattr(sqlite3, "SQLITE_LOCKED", 6)):
            status = "timeout"
    except (OSError, ValueError):
        pass
    return items, int((time.monotonic() - started) * 1000), status


def observe_owner(path, thread, budget_ms):
    started = time.monotonic()
    result = inspect(path, partial=True, deadline=started + max(0, budget_ms - 350) / 1000)
    if result is None:
        return None
    result["owner_ms"] = int((time.monotonic() - started) * 1000)
    result["before"] = watch_snapshot(watched_paths(result["owner"]))
    result["queue"], result["queue_ms"], result["queue_status"] = None, 0, "unavailable"
    db = result["owner"].get("queue_db")
    if result["owner_ms"] + 350 >= budget_ms:
        result["queue_status"] = "timeout"
    elif db:
        try:
            if pathlib.Path(db).parent.resolve() == pathlib.Path(path).parent.parent.resolve():
                result["queue"], result["queue_ms"], result["queue_status"] = queue_snapshot(result["owner"], thread)
        except (OSError, RuntimeError):
            pass
    return result


def observation_snapshot(owner, before, cache, budget_ms):
    """Disk evidence is separately bounded, so a timeout cannot lose the queue."""
    deadline = time.monotonic() + max(0, budget_ms - 350) / 1000
    started = time.monotonic()
    samples = disk_snapshot(owner, cache, deadline)
    disk_ms = int((time.monotonic() - started) * 1000)
    watch = None
    if before is not None and len(samples) == len(owner["locks"]) and before == watch_snapshot(watched_paths(owner)):
        watch = before | {sample["path"]: sample["stat"] for sample in samples.values()}
    return {"samples": samples, "watch": watch, "disk_ms": disk_ms,
            "timed_out": time.monotonic() >= deadline}


def main():
    try:
        request = json.load(sys.stdin)
        if 'watch' in request:
            print(json.dumps(all(stat_signature(path) == signature for path, signature in request['watch'].items())))
            raise SystemExit(0)
        if request.get('observe') is not None:
            print(json.dumps(observation_snapshot(request['observe'], request.get('before'), request.get('cache'), request['budget_ms'])))
            raise SystemExit(0)
        if request.get('disk') is not None:
            print(json.dumps(disk_snapshot(request['disk'], request.get('cache'))))
            raise SystemExit(0)
        path = request['path']
        if request.get('partial'):
            print(json.dumps(observe_owner(path, request['thread'], request['budget_ms'])))
            raise SystemExit(0)
        owner = inspect(path)
        if request.get('terminate') is not None:
            # The caller has verified all loaded threads are idle. Recheck the
            # exact lock and process identity inside the signaling helper.
            if owner is None or owner != request['terminate']:
                raise ValueError('holder changed')
            with open(path, 'rb') as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    pass
                else:
                    raise ValueError('lock released')
            fingerprints = request.get("fingerprints")
            if not fingerprints:
                raise ValueError("missing session evidence")
            current = disk_snapshot(owner, request.get("cache"))
            if {id: sample["fingerprint"] for id, sample in current.items()} != fingerprints:
                raise ValueError("session evidence changed")
            if inspect(path) != owner:
                raise ValueError("holder changed")
            if hasattr(os, 'pidfd_open') and hasattr(signal, 'pidfd_send_signal'):
                fd = os.pidfd_open(owner['pid'])
                try:
                    uid, _, start, _ = process_identity(owner['pid'])
                    if uid != owner['uid'] or start != owner['start']:
                        raise ValueError('holder changed')
                    signal.pidfd_send_signal(fd, signal.SIGTERM)
                finally:
                    os.close(fd)
            else:
                uid, _, start, _ = process_identity(owner['pid'])
                if uid != owner['uid'] or start != owner['start']:
                    raise ValueError('holder changed')
                os.kill(owner['pid'], signal.SIGTERM)
            print('true')
        else:
            print(json.dumps(owner))
    except (OSError, ValueError, subprocess.SubprocessError):
        print('null')


if __name__ == "__main__":
    main()
