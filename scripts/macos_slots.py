"""Per-user ownership of the finite set of Mac development bundle identifiers."""
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from build_lock import FileLock

BUNDLE_PREFIX = "local.velune.development."
SLOTS = ("dev1", "dev2", "dev3")
BUNDLE_IDS = tuple(BUNDLE_PREFIX + slot for slot in SLOTS)
LAUNCH_SERVICES_BUNDLE_ID = re.compile(r'^[ \t]*bundleID="([^"\r\n]+)"[ \t]*$', re.MULTILINE)


def slot_launch_lock(directory, slot):
    return directory / f"{slot}.launch.lock"


def running_slots():
    if sys.platform != "darwin":
        return set()
    try:
        result = subprocess.run(["/usr/bin/lsappinfo", "list"], check=True, capture_output=True,
                                text=True, timeout=10)
    except (OSError, subprocess.SubprocessError) as error:
        raise ValueError("无法查询当前运行的 Mac 应用，请在 Mac 登录会话中重试") from error
    running = set(LAUNCH_SERVICES_BUNDLE_ID.findall(result.stdout))
    return {slot for slot, identifier in zip(SLOTS, BUNDLE_IDS) if identifier in running}


def read_slot(record):
    # An unreadable record names no owner, so the slot is free; running instances are
    # still detected by the launch lock and lsappinfo before it is handed out.
    try:
        value = json.loads(record.read_text())
    except (FileNotFoundError, ValueError):
        return None, 0
    if not isinstance(value, dict):
        return None, 0
    owner, last_used = value.get("workspace"), value.get("lastUsedNs")
    if not isinstance(owner, str) or not Path(owner).is_absolute() or type(last_used) is not int or last_used < 0:
        return None, 0
    return Path(owner), last_used


def write_slot(record, workspace, last_used):
    with tempfile.NamedTemporaryFile(mode="w", dir=record.parent, delete=False) as output:
        temporary = Path(output.name)
        try:
            json.dump(dict(workspace=str(workspace), lastUsedNs=last_used), output)
            output.flush()
            os.fsync(output.fileno())
            os.replace(temporary, record)
        finally:
            temporary.unlink(missing_ok=True)


def recycling_priority(record):
    owner, last_used = record
    if owner is None or not owner.is_dir():
        return False, 0
    return True, last_used


def reserve_slot(directory, records, workspace, last_used):
    ordered = sorted(records, key=lambda slot: recycling_priority(records[slot]))
    ready = []
    waiting = {}
    with ExitStack() as leases:
        for slot in ordered:
            owner, _ = records[slot]
            paths = [slot_launch_lock(directory, slot)]
            if owner is not None:
                build_lock = owner / "build-output/build-state/locks/macos.lock"
                if build_lock.is_file():
                    paths.append(build_lock)
            with ExitStack() as candidate:
                for path in paths:
                    try:
                        candidate.enter_context(FileLock(path, blocking=False))
                    except BlockingIOError:
                        waiting[slot] = path
                        break
                else:
                    leases.enter_context(candidate.pop_all())
                    ready.append(slot)

        running = running_slots()
        for slot in ready:
            if slot not in running:
                write_slot(directory / f"{slot}.json", workspace, last_used)
                return slot, None
        for slot, path in waiting.items():
            if slot not in running:
                return None, path
    raise ValueError("Mac 开发签名槽位 dev1/dev2/dev3 都有实例在运行，请先退出一个开发实例")


def slot_for(directory, workspace, *, allocate=True, touch=False):
    workspace = Path(workspace).resolve(strict=True)
    if not workspace.is_dir():
        raise ValueError("Mac 开发签名槽位需要有效的工作树目录")
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    details = directory.lstat()
    if (not stat.S_ISDIR(details.st_mode) or details.st_uid != os.getuid()
            or details.st_mode & 0o077):
        raise ValueError("Mac 开发签名槽位目录必须由当前用户独占")

    while True:
        with FileLock(directory / "slots.lock"):
            records = {slot: read_slot(directory / f"{slot}.json") for slot in SLOTS}
            last_used = max(time.time_ns(), max(used for _, used in records.values()) + 1)
            for slot, (owner, _) in records.items():
                if owner == workspace:
                    if allocate or touch:
                        write_slot(directory / f"{slot}.json", workspace, last_used)
                    return slot
            if not allocate:
                raise ValueError("Mac 开发签名槽位已变化，请重新构建")
            slot, wait_for = reserve_slot(directory, records, workspace, last_used)
            if slot is not None:
                return slot
        # A launch or build can need the registry while it holds this lock.
        with FileLock(wait_for):
            pass
