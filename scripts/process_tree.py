"""Best-effort termination of a producer and its descendant processes."""
import os
import signal
import time

import process_identity


def descendants(root_pid, table=None):
    table = process_identity.process_table() if table is None else table
    children = {}
    for pid, row in table.items():
        children.setdefault(row["ppid"], []).append(pid)
    found = {}
    pending = list(children.get(root_pid, []))
    while pending:
        pid = pending.pop(0)
        if pid in found:
            continue
        found[pid] = table[pid]["start"]
        pending.extend(children.get(pid, []))
    return found


def _scan(child, known, include_process_group=False):
    table = process_identity.process_table()
    if child.pid in table:
        known.update(descendants(child.pid, table))
    if include_process_group:
        try:
            own_pgid = os.getpgid(os.getpid())
            pgid = own_pgid if own_pgid == os.getpid() else None
        except (ProcessLookupError, PermissionError):
            pgid = None
        if pgid is not None:
            known.update({pid: row["start"] for pid, row in table.items()
                          if row.get("pgid") == pgid and pid != os.getpid()})
    return table


def _living(known):
    return {pid: start for pid, start in known.items() if process_identity.matches(pid, start)}


def _signal(child, known, signum):
    for pid, start in reversed(list(known.items())):
        if not process_identity.matches(pid, start):
            continue
        try:
            os.kill(pid, signum)
        except (ProcessLookupError, PermissionError):
            pass
    if child.poll() is None:
        try:
            os.kill(child.pid, signum)
        except (ProcessLookupError, PermissionError):
            pass


def _wait_until_reaped(child, known, timeout, include_process_group=False):
    deadline = time.monotonic() + timeout
    while True:
        _scan(child, known, include_process_group)
        living = _living(known)
        if child.poll() is not None and not living:
            return True, known
        if time.monotonic() >= deadline:
            return False, known
        time.sleep(0.05)


def terminate_process_tree(child, signum=signal.SIGTERM, grace=2.0, include_process_group=False):
    """Terminate child's descendants and child, then wait for them to disappear.

    The child normally shares the caller's process group so externally directed
    group signals already reach every descendant.  This routine additionally
    targets only the producer subtree, which lets the input watcher stop that
    subtree without killing build-support itself.  It is necessarily best
    effort for processes that deliberately detach from the tree.
    """
    known = {}
    _scan(child, known, include_process_group)
    if child.poll() is not None and not _living(known):
        return True
    _signal(child, known, signum)
    settled, known = _wait_until_reaped(child, known, 0.2 if signum == signal.SIGKILL else grace, include_process_group)
    if settled:
        return True
    _scan(child, known, include_process_group)
    _signal(child, known, signal.SIGKILL)
    settled, known = _wait_until_reaped(child, known, grace, include_process_group)
    return settled


def process_group_members(pgid, table=None):
    table = process_identity.process_table() if table is None else table
    return {pid: row["start"] for pid, row in table.items() if row.get("pgid") == pgid}


def terminate_process_group(pgid, expected_leader_start=None, grace=1.0):
    """Terminate a process group after its leader has exited.

    A live group id cannot be recycled while any member remains.  If the
    leader pid itself is visible again with a different start time, the id was
    reused and no signal is sent.  Members are still verified by start time
    immediately before each signal.
    """
    if not isinstance(pgid, int) or pgid <= 0:
        return True
    table = process_identity.process_table()
    leader = table.get(pgid)
    if leader and expected_leader_start and leader.get("start") != expected_leader_start:
        return False
    for signum, timeout in ((signal.SIGTERM, grace), (signal.SIGKILL, grace)):
        table = process_identity.process_table()
        members = process_group_members(pgid, table)
        if not members:
            return True
        for pid, start in members.items():
            if pid == os.getpid() or not process_identity.matches(pid, start):
                continue
            try:
                os.kill(pid, signum)
            except (ProcessLookupError, PermissionError):
                pass
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            members = process_group_members(pgid)
            living = {pid: start for pid, start in members.items()
                      if process_identity.matches(pid, start)}
            if not living:
                return True
            time.sleep(0.05)
    return not process_group_members(pgid)
