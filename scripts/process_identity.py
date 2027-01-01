"""PID plus start-time identity checks.

PID-only liveness and signals are unsafe after PID reuse.  These helpers use
ps(1) because it works on both macOS and the Linux build hosts without a
third-party dependency.
"""
import os
import subprocess


def _ps_environment():
    # lstart follows the caller's locale and time zone; records are shared across sessions.
    return {**os.environ, "LC_ALL": "C", "TZ": "UTC"}


def _parse_row(line):
    parts = line.strip().split(None, 4)
    if len(parts) != 5:
        return None
    try:
        pid = int(parts[0])
        ppid = int(parts[1])
        pgid = int(parts[2])
    except ValueError:
        return None
    state = parts[3]
    start = " ".join(parts[4].split())
    return pid, {"ppid": ppid, "pgid": pgid, "state": state, "start": start} if start else None


def process_row(pid):
    if not isinstance(pid, int) or pid <= 0:
        return None
    result = subprocess.run(
        ["ps", "-p", str(pid), "-ww", "-o", "pid=,ppid=,pgid=,stat=,lstart="],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=_ps_environment(),
    )
    if result.returncode != 0:
        return None
    for line in result.stdout.splitlines():
        row = _parse_row(line)
        if row and row[0] == pid:
            return row[1]
    return None


def process_table():
    result = subprocess.run(
        ["ps", "-axww", "-o", "pid=,ppid=,pgid=,stat=,lstart="],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=_ps_environment(),
    )
    rows = {}
    if result.returncode != 0:
        return rows
    for line in result.stdout.splitlines():
        row = _parse_row(line)
        if row and row[1]:
            rows[row[0]] = row[1]
    return rows


def start_time(pid):
    row = process_row(pid)
    return row.get("start") if row else None


def matches(pid, start):
    if not isinstance(pid, int) or pid <= 0 or not start:
        return False
    row = process_row(pid)
    return bool(row and row.get("start") == start and not row.get("state", "").startswith("Z"))
