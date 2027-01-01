"""Persistent tickets and leases; callers serialize mutations with decide.lock."""

import contextlib
import os
import re
from pathlib import Path

import build_queue
import process_identity
import process_tree


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def owned(record, identities=None):
    start = record.get("owner_start")
    if not start:
        return alive(record["pid"])
    if identities is None:
        return process_identity.matches(record["pid"], start)
    row = identities.get(record["pid"])
    return bool(row and row["start"] == start and not row["state"].startswith("Z"))


def lease_files(directory):
    # Old recorders remove dead lease-*.json paths themselves. The new lease
    # must survive that deletion until its orphaned child group is cleaned up.
    yield from directory.glob("active-*.json")
    yield from (path for path in directory.glob("lease-*.json") if not path.is_symlink())


def legacy_alias(path):
    return path.with_name(path.name.replace("active-", "lease-", 1))


def publish_lease(directory, entry):
    path = directory / f"active-{entry['pid']}.json"
    build_queue.write_json(path, entry)
    alias = legacy_alias(path)
    # Old worktrees and the already-running old recorder can read the same
    # authoritative record. Deleting the view cannot delete the lease itself.
    try:
        alias.unlink(missing_ok=True)
        alias.symlink_to(path.name)
    except BaseException:
        path.unlink(missing_ok=True)
        raise
    return path


def remove_lease(path, entry):
    if path.name.startswith("active-"):
        alias = legacy_alias(path)
        with contextlib.suppress(FileNotFoundError):
            if alias.is_symlink() and os.readlink(alias) == path.name:
                alias.unlink(missing_ok=True)
    path.unlink(missing_ok=True)
    nested = entry.get("nested_lock")
    if nested:
        nested = Path(nested)
        if nested.parent.resolve() == path.parent.resolve() and re.fullmatch(r"nested-\d+-\d+\.lock", nested.name):
            for file in (nested, nested.with_suffix(".lane.lock"), nested.with_suffix(".priority.lock")):
                file.unlink(missing_ok=True)


def leases(directory, *, reap=False, identities=None):
    found = []
    for path in lease_files(directory):
        lease = build_queue.read_json(path)
        if not lease:
            continue
        if owned(lease, identities):
            found.append(lease)
        elif reap:
            if lease.get("child_start"):
                process_tree.terminate_process_group(lease["child_pid"], lease["child_start"])
            remove_lease(path, lease)
    return found


def tickets(directory, *, reap=False, identities=None):
    found = []
    # The old exclusive owner must never queue behind a new ticket that waits
    # for its exclusive lock. Old host_admission reads only ticket-*.
    for path in sorted(directory.glob("wait-*.json")):
        job = build_queue.read_json(path)
        if job and owned(job, identities):
            found.append(job)
        elif reap:
            path.unlink(missing_ok=True)
    return found
