"""Coalesce queued build requests for one worktree and target.

The queue is advisory coordination between copies of this script.  It never
replaces the per-worktree build lock or the host-wide resource scheduler, and it
only records local process ownership so crashed holders do not pin a request.
"""
import fcntl
import hashlib
import json
import os
import signal
import time
import uuid
from contextlib import contextmanager
from pathlib import Path

import process_identity

TERMINAL = {"done", "failed", "canceled", "stale"}
ACTIVE = {"waiting", "running"}
TERMINAL_RETENTION_S = 3600.0



def stable_json(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def request_key(target, profile, identity):
    material = stable_json({"target": target, "profile": profile, "identity": identity})
    return hashlib.sha256(material.encode()).hexdigest()


def read_json(path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    temporary.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")
    os.replace(temporary, path)


@contextmanager
def state_lock(state_dir):
    state_dir = Path(state_dir)
    state_dir.mkdir(parents=True, exist_ok=True)
    with (state_dir / "state.lock").open("a+") as handle:
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX)
        try:
            yield
        finally:
            fcntl.flock(handle.fileno(), fcntl.LOCK_UN)


def pid_alive(pid, start):
    return process_identity.matches(pid, start)


def request_path(state_dir, request_id):
    return Path(state_dir) / "requests" / f"{request_id}.json"


def load_request(state_dir, request_id):
    return read_json(request_path(state_dir, request_id))


def save_request(state_dir, record):
    record["updated"] = time.time()
    write_json(request_path(state_dir, record["id"]), record)


def active_request_files(state_dir):
    requests = Path(state_dir) / "requests"
    if not requests.is_dir():
        return []
    return sorted(requests.glob("*.json"))


def expire_terminal(state_dir, now):
    requests = Path(state_dir) / "requests"
    if not requests.is_dir():
        return
    for path in requests.glob("*.json"):
        record = read_json(path)
        if record and record.get("state") in TERMINAL and now - record.get("updated", 0) > TERMINAL_RETENTION_S:
            path.unlink(missing_ok=True)


def dead_active(state_dir, record):
    state = record.get("state")
    if state == "waiting":
        return not pid_alive(record.get("holder"), record.get("holder_start"))
    if state == "running":
        return not pid_alive(record.get("runner"), record.get("runner_start"))
    return False


def stop_waiting_launcher(record):
    pid = record.get("launcher")
    start = record.get("launcher_start")
    if not pid_alive(pid, start):
        return
    try:
        if os.getpgid(pid) != pid:
            return
        os.killpg(pid, signal.SIGTERM)
    except (ProcessLookupError, PermissionError):
        pass


def retire_dead_owner(state_dir, record):
    if record.get("state") == "waiting":
        stop_waiting_launcher(record)
    record["state"] = "failed"
    record["exit"] = 1
    record["reason"] = "owner-exited"
    save_request(state_dir, record)


def target_id(target):
    return hashlib.sha256(stable_json(target).encode()).hexdigest()


def register(state_dir, key, target, profile, identity):
    """Register a request, merge exact duplicates, and supersede stale waiting input."""
    now = time.time()
    with state_lock(state_dir):
        expire_terminal(state_dir, now)
        active = []
        group = target_id(target)
        for path in active_request_files(state_dir):
            record = read_json(path)
            if not record or record.get("state") not in ACTIVE:
                continue
            if dead_active(state_dir, record):
                retire_dead_owner(state_dir, record)
                continue
            if record.get("target_id") == group:
                active.append(record)
        exact = [record for record in active if record.get("key") == key]
        if exact:
            return max(exact, key=lambda item: item.get("created", 0)), False
        for record in active:
            if record.get("state") == "waiting":
                record["state"] = "stale"
                record["exit"] = 3
                record["reason"] = "superseded-by-newer-input"
                save_request(state_dir, record)
        record = {
            "id": uuid.uuid4().hex,
            "key": key,
            "target_id": group,
            "target": target,
            "profile": profile,
            "identity": identity,
            "state": "waiting",
            "created": now,
            "updated": now,
            "holder": os.getpid(),
            "holder_start": process_identity.start_time(os.getpid()),
            "runner": None,
            "runner_start": None,
            "exit": None,
            "reason": None,
        }
        save_request(state_dir, record)
        return record, True


def attach_launcher(state_dir, request_id, pid):
    with state_lock(state_dir):
        record = load_request(state_dir, request_id)
        if record and record.get("state") == "waiting":
            record["launcher"] = pid
            record["launcher_start"] = process_identity.start_time(pid)
            save_request(state_dir, record)


def claim(state_dir, request_id):
    with state_lock(state_dir):
        record = load_request(state_dir, request_id)
        if not record or record.get("state") != "waiting" or not pid_alive(record.get("holder"), record.get("holder_start")):
            return False
        record["state"] = "running"
        record["runner"] = os.getpid()
        record["runner_start"] = process_identity.start_time(os.getpid())
        save_request(state_dir, record)
        return True


def finish(state_dir, request_id, state, exit_code=None, reason=None, result=None):
    if state not in TERMINAL:
        raise ValueError(f"未知队列终态：{state}")
    with state_lock(state_dir):
        record = load_request(state_dir, request_id)
        if not record or record.get("state") in TERMINAL:
            return
        record["state"] = state
        record["exit"] = exit_code
        record["reason"] = reason
        if result is not None:
            record["result"] = result
        save_request(state_dir, record)


def cancel_unfinished(state_dir, request_id, reason="owner-canceled"):
    record = load_request(state_dir, request_id)
    if not record or record.get("state") in TERMINAL:
        return
    finish(state_dir, request_id, "canceled", exit_code=130, reason=reason)


def wait_result(state_dir, request_id, interval=0.5):
    while True:
        with state_lock(state_dir):
            record = load_request(state_dir, request_id)
            if not record:
                return {"state": "failed", "exit": 1, "reason": "queue-record-missing"}
            if record.get("state") in TERMINAL:
                return record
            if dead_active(state_dir, record):
                retire_dead_owner(state_dir, record)
                return record
        time.sleep(interval)
