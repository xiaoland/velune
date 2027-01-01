"""Read Claude's per-process activity inside a Linux Cage guest."""

import ctypes
import datetime
import json
import os
import re
import select
import sys
import time
from pathlib import Path


class WatchUnavailable(Exception):
    pass


class ActivityEvents:
    # inotify on the account's sessions, not just the shared history. Also
    # watch creation of a new transcript for a previously unseen account.
    CREATED = 0x100 | 0x80
    REMOVED = 0x200 | 0x40 | 0x400 | 0x800
    CLOSED_WRITE = 0x08

    def __init__(self):
        self.libc = ctypes.CDLL(None, use_errno=True)
        self.events = self.libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
        if self.events < 0:
            raise OSError(ctypes.get_errno(), "inotify")
        self.descriptors = [self.events]

    def directory(self, path, mask):
        if self.libc.inotify_add_watch(self.events, os.fsencode(path), mask) < 0:
            error = ctypes.get_errno()
            if error != 2:  # A missing directory is covered by its parent.
                raise WatchUnavailable(error)

    def account(self, config):
        self.directory(config, self.CREATED | self.REMOVED)
        self.directory(config / "sessions", self.CREATED | self.REMOVED | self.CLOSED_WRITE)

    def process(self, pid):
        if hasattr(os, "pidfd_open"):
            try:
                self.descriptors.append(os.pidfd_open(pid))
            except ProcessLookupError:
                pass
            except OSError as error:
                raise WatchUnavailable() from error

    def wait(self, seconds):
        poll = select.poll()
        for fd in self.descriptors:
            poll.register(fd, select.POLLIN)
        return bool(poll.poll(max(0, int(seconds * 1000))))

    def close(self):
        for fd in self.descriptors:
            os.close(fd)


AGENT_FILE = re.compile(r"agent-([A-Za-z0-9_-]+)\.meta\.json")
NOTICE_TAIL_BYTES = 16 * 1024 * 1024
INTERRUPTION_TAIL_BYTES = 256 * 1024


def modified_ms(path):
    return int(path.stat().st_mtime * 1000)


def tail_lines(path, limit):
    """Lines in the last `limit` bytes, without a record cut by the start."""
    try:
        with path.open("rb") as handle:
            start = max(0, handle.seek(0, os.SEEK_END) - limit)
            handle.seek(start)
            return handle.read().split(b"\n")[1 if start else 0:]
    except OSError:
        return []


def ends_interrupted(transcript):
    """Whether the last message in the transcript is Claude's interruption marker."""
    for line in reversed(tail_lines(transcript, INTERRUPTION_TAIL_BYTES)):
        try:
            record = json.loads(line)
            if record.get("type") not in ("user", "assistant"):
                continue
            content = record["message"]["content"]
            text = content if isinstance(content, str) else content[0].get("text")
        except (ValueError, KeyError, IndexError, TypeError, AttributeError):
            continue
        return record["type"] == "user" and isinstance(text, str) and text.startswith("[Request interrupted by user")
    return False


def child_facts(directory, events=None):
    """Raw facts about a session's sub-agents. The rule that turns them into
    running or ended lives in agent-runtime (`claude_running_ids`)."""
    if directory.is_symlink() or directory.parent.is_symlink() or not directory.is_dir():
        return []
    if events:
        events.directory(directory, events.CREATED | events.CLOSED_WRITE)
    found = []
    for entry in sorted(directory.iterdir()):
        match = AGENT_FILE.fullmatch(entry.name)
        transcript = directory / f"agent-{match[1]}.jsonl" if match else None
        if not match or entry.is_symlink() or not transcript.is_file():
            continue
        try:
            with entry.open("rb") as handle:
                meta = json.loads(handle.read(64 * 1024))
            finished = isinstance(meta, dict) and meta.get("finished") is True
            found.append({"agent": match[1], "finished": finished,
                          "interrupted": not finished and ends_interrupted(transcript),
                          "metaMs": modified_ms(entry), "transcriptMs": modified_ms(transcript)})
        except (OSError, ValueError):
            continue
    return found


def tag(text, name):
    match = re.search(rf"<{name}>(.*?)</{name}>", text, re.S)
    return match.group(1).strip() if match else None


def notice_facts(transcript):
    """The newest <task-notification> per agent: only task-id, status and the
    record time are read from the parent transcript."""
    newest = {}
    for line in tail_lines(transcript, NOTICE_TAIL_BYTES):
        if b"task-notification" not in line:
            continue
        try:
            record = json.loads(line)
            origin = record.get("origin")
            content = record["message"]["content"]
            if record.get("type") != "user" or not isinstance(origin, dict) or origin.get("kind") != "task-notification" or not isinstance(content, str):
                continue
            agent, status = tag(content, "task-id"), tag(content, "status")
            at = datetime.datetime.fromisoformat(record["timestamp"].replace("Z", "+00:00"))
        except (ValueError, KeyError, TypeError, AttributeError):
            continue
        if agent and status:
            newest[agent] = {"agent": agent, "status": status, "atMs": int(at.timestamp() * 1000)}
    return list(newest.values())


def session_facts(project, session_id, busy, events=None):
    children = child_facts(project / session_id / "subagents", events)
    # Notifications only matter to an agent whose meta is not finished yet.
    notices = notice_facts(project / f"{session_id}.jsonl") if any(not c["finished"] for c in children) else []
    return {"session": session_id, "busy": busy, "children": children, "notices": notices}


def running_sessions(agent_dir, proc_dir, events=None):
    projects = agent_dir / "projects"
    if events:
        events.account(agent_dir)
        events.account(Path.home() / ".claude")
        events.directory(projects, events.CREATED | events.REMOVED)
    if not projects.is_dir():
        return []
    project_dirs = [project for project in projects.iterdir() if project.is_dir()]
    if events:
        for project in project_dirs:
            events.directory(project, events.CREATED | events.REMOVED)
    active = {}
    for process in proc_dir.glob("[0-9]*"):
        try:
            if not process.name.isdecimal() or (process / "comm").read_bytes().strip() != b"claude":
                continue
            env = dict(
                entry.split(b"=", 1)
                for entry in (process / "environ").read_bytes().split(b"\0")
                if entry.startswith((b"CLAUDE_CONFIG_DIR=", b"HOME="))
            )
            home = env.get(b"HOME")
            if b"CLAUDE_CONFIG_DIR" in env:
                config = Path(os.fsdecode(env[b"CLAUDE_CONFIG_DIR"]))
            elif home:
                config = Path(os.fsdecode(home)) / ".claude"
            else:
                continue
            if not config.is_absolute():
                continue
            if events:
                events.account(config)
            with (config / "sessions" / f"{process.name}.json").open("rb") as record:
                session = json.loads(record.read(64 * 1024))
            if not isinstance(session, dict):
                continue
            busy = session.get("status") in ("busy", "waiting")
            if session.get("pid") != int(process.name):
                continue
            # Field 22 (starttime) follows the parenthesized name, which may contain spaces.
            start = (process / "stat").read_text().rsplit(")", 1)[1].split()[19]
            if session.get("procStart") != start:
                continue
            session_id = session.get("sessionId")
            if not isinstance(session_id, str) or not re.fullmatch(
                r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}", session_id
            ):
                continue
            for project in project_dirs:
                transcript = project / f"{session_id}.jsonl"
                account_transcript = config / "projects" / project.name / transcript.name
                if (
                    transcript.is_file()
                    and account_transcript.is_file()
                    and transcript.samefile(account_transcript)
                ):
                    if events:
                        events.process(int(process.name))
                    # Async sub-agents outlive the parent turn, so every live process
                    # reports them, busy or not.
                    facts = session_facts(project, session_id, busy, events)
                    if busy or facts["children"]:
                        active[session_id] = facts
                    break
        except json.JSONDecodeError:
            # Replacing a session record in place can expose a partial write.
            # Do not publish its absence as a successful idle observation.
            raise
        except (OSError, ValueError, IndexError):
            # A process can exit or replace its status record during the scan.
            continue
    return [active[key] for key in sorted(active)]


def observe(agent_dir, proc_dir, previous, seconds):
    # Install watches *before* each read. A replacement racing the scan either
    # appears in that read or wakes poll. Reopen after directory replacement.
    deadline = time.monotonic() + seconds
    while previous is not None:
        try:
            events = ActivityEvents()
        except (AttributeError, OSError):
            break
        try:
            current = running_sessions(agent_dir, proc_dir, events)
            if current != previous:
                return current
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not events.wait(remaining):
                break
        except WatchUnavailable:
            break
        finally:
            events.close()
    return running_sessions(agent_dir, proc_dir)


if __name__ == "__main__":
    previous = json.loads(sys.argv[2]) if len(sys.argv) > 2 else None
    seconds = float(sys.argv[3]) if previous is not None else 0
    print(json.dumps(observe(Path(sys.argv[1]), Path("/proc"), previous, seconds)))
