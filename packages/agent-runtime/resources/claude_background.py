"""Transport for the Rust Claude background task projection."""

import hashlib
import stat
import subprocess

TASK_BATCH_BYTES = 3 * 1024 * 1024
TASK_BATCH_RECORDS = 4096
TASK_OUTPUT_BYTES = 65536


def task_blocks(value):
    if isinstance(value, str):
        return value[:70000]
    if not isinstance(value, list):
        return None
    result = []
    for block in value:
        if not isinstance(block, dict):
            continue
        kind = block.get("type")
        if kind == "tool_use":
            name = block.get("name", "")
            if isinstance(name, str) and (name in ("Bash", "Monitor", "Agent", "Task", "TaskStop")
                                          or name.startswith("mcp__")):
                args = block.get("input") or {}
                args = args if isinstance(args, dict) else {}
                use = {"type": kind, "id": block.get("id"), "name": name}
                if name == "TaskStop":
                    use["task_id"] = args.get("task_id")
                else:
                    use["description"] = args.get("description")
                result.append(use)
        elif kind == "tool_result":
            result.append({"type": kind, "tool_use_id": block.get("tool_use_id"),
                           "content": task_blocks(block.get("content")),
                           "is_error": block.get("is_error")})
        elif kind == "text" and isinstance(block.get("text"), str):
            result.append({"type": kind, "text": block["text"][:70000]})
    return result


def task_record(row, session):
    if not isinstance(row, dict):
        raise ValueError("expected a transcript object")
    if row.get("sessionId") != session or row.get("isSidechain"):
        return None
    kind = row.get("type")
    if kind == "assistant":
        blocks = task_blocks((row.get("message") or {}).get("content"))
        blocks = [b for b in blocks if b["type"] == "tool_use"] if isinstance(blocks, list) else []
        return {"type": kind, "blocks": blocks} if blocks else None
    if kind == "user":
        origin = row.get("origin") or {}
        receipt = row.get("toolUseResult")
        message = (row.get("message") or {}).get("content")
        if isinstance(message, str) and origin.get("kind") == "task-notification":
            return {"type": "notice", "text": message[:70000]}
        if isinstance(receipt, dict):
            receipt = {key: val for key, val in receipt.items()
                       if key in ("backgroundTaskId", "backgroundOutputPath", "taskId", "task_id", "task_type")}
        elif isinstance(receipt, list):
            # An MCP tool must also have a correlated tool use in this transcript.
            receipt = task_blocks(receipt)
        if receipt:
            return {"type": kind, "receipt": receipt, "blocks": task_blocks(message),
                    "at": timestamp(row.get("timestamp"))}
    if kind == "queue-operation" and row.get("operation") == "enqueue":
        content = row.get("content")
        if isinstance(content, str) and content.lstrip().startswith("<task-notification>"):
            return {"type": "notice", "text": content[:70000]}
    if kind == "attachment":
        attachment = row.get("attachment") or {}
        if attachment.get("type") == "queued_command":
            origin = attachment.get("origin") or {}
            prompt = attachment.get("prompt")
            if origin.get("kind") == "task-notification":
                if isinstance(prompt, str):
                    return {"type": "notice", "text": prompt[:70000]}
                return {"type": "notice_blocks", "blocks": task_blocks(prompt)}
        if attachment.get("type") == "task_status":
            return {"type": "status", "at": timestamp(row.get("timestamp")), **{key: attachment.get(key) for key in
                    ("taskId", "taskType", "description", "outputFilePath", "status")}}
    return None


def task_session_owner(home, session):
    for path in os.scandir(os.path.join(home, "sessions")):
        if not path.name.endswith(".json") or not path.name[:-5].isdecimal() or not path.is_file(follow_symlinks=False):
            continue
        try:
            pid = int(path.name[:-5])
            with open(path.path, "rb") as file:
                row = json.loads(file.read(65536))
            if pid <= 1 or row.get("pid") != pid or row.get("sessionId") != session:
                continue
            started_at = row.get("startedAt")
            if not isinstance(started_at, int) or started_at <= 0:
                continue
            os.kill(pid, 0)
            if sys.platform.startswith("linux"):
                with open(f"/proc/{pid}/stat") as file:
                    fields = file.read().rsplit(")", 1)[1].split()
                with open(f"/proc/{pid}/comm") as file:
                    program = file.read().strip()
                if fields[0] == "Z" or row.get("procStart") != fields[19] or program != "claude":
                    continue
            else:
                env = dict(os.environ, LC_ALL="C")
                process = subprocess.run(["ps", "-p", str(pid), "-o", "lstart=", "-o", "comm="],
                                         env=env, capture_output=True, text=True, timeout=1)
                start = process.stdout.strip().split(None, 5)
                if len(start) != 6 or os.path.basename(start[5]) != "claude":
                    continue
                started = datetime.datetime.strptime(" ".join(start[:5]), "%a %b %d %H:%M:%S %Y").timestamp()
                if not 0 <= started_at / 1000 - started <= 30:
                    continue
            return started_at
        except (OSError, ValueError, TypeError, IndexError, subprocess.SubprocessError):
            continue
    return None


def task_cursor(file, offset):
    position = max(0, offset - 256)
    file.seek(position)
    return file.read(offset - position).hex()


def task_transcript(path, request):
    cursor = request.get("cursor") or {}
    records = []
    size = 0
    has_more = False
    with open(path, "rb") as file:
        info = os.fstat(file.fileno())
        identity = f"{info.st_dev}:{info.st_ino}"
        offset = cursor.get("offset", 0)
        reset = (cursor.get("identity") != identity or not 0 <= offset <= info.st_size
                 or cursor.get("anchor") != task_cursor(file, offset)
                 or (info.st_size == cursor.get("size") and info.st_mtime_ns != cursor.get("modified")))
        damage = cursor.get("damage")
        if not reset and damage:
            # A repaired row may be far from the tail, even if the file also grew.
            file.seek(damage["offset"])
            reset = hashlib.sha256(file.read(damage["length"])).hexdigest() != damage["digest"]
        damage = None if reset else damage
        offset = 0 if reset else offset
        file.seek(offset)
        while offset < info.st_size:
            line = file.readline(info.st_size - offset)
            if not line.endswith(b"\n"):
                break
            try:
                record = task_record(json.loads(line), request["nativeId"]) if line.strip() else None
                if record:
                    weight = len(json.dumps(record, ensure_ascii=False).encode())
                    if records and (size + weight > TASK_BATCH_BYTES or len(records) == TASK_BATCH_RECORDS):
                        has_more = True
                        break
                    records.append(record)
                    size += weight
            except (ValueError, TypeError, AttributeError):
                if damage is None:
                    damage = {"offset": offset, "length": len(line), "digest": hashlib.sha256(line).hexdigest()}
            offset += len(line)
        next_cursor = {"identity": identity, "offset": offset, "anchor": task_cursor(file, offset),
                       "size": info.st_size, "modified": info.st_mtime_ns, "damage": damage}
    try:
        owner = task_session_owner(request["home"], request["nativeId"])
    except OSError:
        owner = None
    if owner is None and os.path.realpath(request["home"]) != os.path.realpath(os.path.expanduser("~/.claude")):
        home = os.path.expanduser("~/.claude")
        account_transcript = os.path.join(home, "projects", os.path.basename(os.path.dirname(path)), os.path.basename(path))
        try:
            if os.path.samefile(path, account_transcript):
                owner = task_session_owner(home, request["nativeId"])
        except OSError:
            pass
    return {"cursor": next_cursor, "reset": reset, "records": records, "hasMore": has_more,
            "project": os.path.basename(os.path.dirname(path)), "ownerStartedAt": owner}


def task_output(request):
    # A record may name a file, but must not redirect reads outside this
    # session's Claude output directory (including via symlinks or special files).
    path = request["path"]
    project = request.get("project")
    if project is None:
        transcript = sessions(request["roots"], request["nativeId"]).get(request["nativeId"] + ".jsonl")
        if transcript is None:
            return {"available": False}
        project = os.path.basename(os.path.dirname(transcript))
    base = f"claude-{os.getuid()}"
    roots = ("/tmp", "/private/tmp", os.getenv("CLAUDE_CODE_TMPDIR"))
    for root in filter(None, roots):
        expected = os.path.join(root, base, project, request["nativeId"], "tasks")
        if os.path.dirname(path) == expected and os.path.basename(path) == request["taskId"] + ".output":
            break
    else:
        return {"available": False}
    parts = [base, project, request["nativeId"], "tasks", os.path.basename(path)]
    if any(not part or part in (".", "..") or "/" in part for part in parts):
        return {"available": False}
    fds = []
    try:
        directory = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
        fds.append(os.open(os.path.realpath(root), directory))
        for part in parts[:-1]:
            fds.append(os.open(part, directory, dir_fd=fds[-1]))
        fd = os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fds[-1])
        with os.fdopen(fd, "rb") as file:
            info = os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.getuid():
                return {"available": False}
            start = max(0, info.st_size - TASK_OUTPUT_BYTES)
            file.seek(max(0, start - 1))
            if start:
                at_line_start = file.read(1) == b"\n"
                if not at_line_start:
                    file.readline(TASK_OUTPUT_BYTES)
            output = file.read(max(0, info.st_size - file.tell()))
        return {"available": True, "text": output.decode("utf-8", "replace"),
                "truncated": start > 0}
    except OSError:
        return {"available": False}
    finally:
        for fd in reversed(fds):
            os.close(fd)
