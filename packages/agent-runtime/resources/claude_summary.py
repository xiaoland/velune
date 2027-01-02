"""Continuation of an indexed Claude summary. The host owns all persistence."""
import hashlib


def assistant_activity(entry):
    if claude_api_error(entry):
        return "failure"
    model = (entry.get("message") or {}).get("model")
    if (entry.get("isSynthetic") or entry.get("is_synthetic")
            or (isinstance(model, str) and model.startswith("<"))):
        return None
    content = (entry.get("message") or {}).get("content")
    if (isinstance(content, str) and content.strip()) or any((block.get("type") == "text" and block.get("text"))
           or (block.get("type") == "tool_use" and block.get("name") == "AskUserQuestion")
           for block in claude_native_blocks(entry)):
        return "content"
    if any(block.get("type") in ("thinking", "tool_use") for block in claude_native_blocks(entry)):
        return "progress"
    return None


def native_activity(branch, records, previous=None, previous_version=None, offset=0):
    activity = dict(previous or {"contentAtUnixMs": None, "failure": None})
    positions = {id(row): offset + index for index, row in enumerate(records, 1)}
    by_uuid = {row["uuid"]: positions[id(row)] for row in records if isinstance(row.get("uuid"), str)}
    version = previous_version
    for entry, event in claude_events(branch, records):
        if event in ("prompt", "steer"):
            content = (entry.get("message") or {}).get("content")
            if not ((isinstance(content, str) and content.strip())
                    or any(b.get("type") in ("text", "image") for b in claude_native_blocks(entry))):
                continue
            kind = "content"
        elif event == "runtime" and isinstance(entry.get("refusedMessageId"), str):
            kind = "failure"
        elif event == "assistant":
            kind = entry.get("_activity") if "_activity" in entry else assistant_activity(entry)
            if kind is None:
                continue
        else:
            continue
        at = timestamp(entry.get("timestamp"))
        if kind == "failure":
            activity["failure"] = {"eventId": entry["uuid"], "occurredAtUnixMs": at}
        else:
            activity["failure"] = None
        if kind in ("content", "failure"):
            if kind == "content" and at is not None:
                activity["contentAtUnixMs"] = max(activity["contentAtUnixMs"] or at, at)
            sequence = by_uuid.get(entry.get("_journal_uuid", entry.get("uuid")))
            if sequence is not None and (version is None or sequence > version["sequence"]):
                version = dict(messageId=entry["uuid"], sequence=sequence,
                               legacyUnixMs=max((value for value in (activity["contentAtUnixMs"], at, (version or {}).get("legacyUnixMs")) if value is not None), default=None))
    return activity, version


def summary_records(file):
    # The active branch is known only at EOF. Keep the evidence needed to
    # identify inputs, without retaining tool I/O, reasoning or image data.
    keys = ("type", "uuid", "parentUuid", "isSidechain", "cwd", "timestamp",
            "isMeta", "isCompactSummary", "refusedMessageId", "promptId", "origin")
    for entry in journal_records(file):
        kind = entry.get("type")
        if ((isinstance(kind, str) and kind in TITLE_FIELDS) or entry.get("subtype") == "compact_boundary"
                or claude_command_caveat(entry)):
            yield entry
            continue
        row = {key: entry[key] for key in keys if key in entry}
        if kind == "assistant":
            row["_activity"] = assistant_activity(entry)
            row["message"] = {"model": (entry.get("message") or {}).get("model")}
        elif kind == "queue-operation" and entry.get("operation") == "remove":
            row.update((key, entry.get(key)) for key in ("operation", "commandUuid", "deliveryId", "reason"))
        elif claude_steer(entry):
            data = entry["attachment"]
            row["attachment"] = {k: data[k] for k in ("type", "source_uuid", "delivery_id", "commandMode",
                                                       "rowSource", "timestamp", "prompt") if k in data}
            trim_input(row["attachment"].get("prompt"))
        elif (kind == "user" and not entry.get("isSidechain") and not entry.get("isMeta")
              and not entry.get("isCompactSummary") and not isinstance(entry.get("refusedMessageId"), str)
              and not (isinstance(entry.get("origin"), dict) and entry["origin"].get("kind") == "task-notification")):
            row = entry
            row.pop("toolUseResult", None)
            trim_input((row.get("message") or {}).get("content"))
        yield row


def trim_input(content):
    if isinstance(content, list):
        for block in content:
            if block.get("type") == "image" and isinstance(block.get("source"), dict):
                block["source"].pop("data", None)
            elif block.get("type") == "tool_result":
                block.pop("content", None)


def prefix_boundary(file, size):
    if not size:
        return None
    file.seek(0)
    head = file.read(min(size, 8192))
    file.seek(max(0, size - 8192))
    tail = file.read(min(size, 8192))
    if not tail.endswith(b"\n"):
        return None
    return hashlib.sha256(head + tail).hexdigest()


def last_leaf(records):
    return next((record["uuid"] for record in reversed(records)
                 if record.get("type") in ("user", "assistant")
                 and not record.get("isSidechain") and isinstance(record.get("uuid"), str)), None)


def latest_title(records, kind):
    return next((value.strip() for row in reversed(records) if row.get("type") == kind
                 and isinstance((value := row.get(TITLE_FIELDS[kind])), str) and value.strip()), None)


def extend_summary(path, native_id, records, seed):
    cursor, previous = seed["cursor"], seed["summary"]
    if previous.get("nativeActivity") is None or "recordCount" not in cursor:
        return None
    leaf = last_leaf(records) or cursor["leaf"]
    edges = {row["uuid"]: row for row in records
             if isinstance(row.get("uuid"), str) and not row.get("isSidechain")}
    # Only an extension of the exact previous branch preserves its first user.
    # Replaying another branch or a compacted chain requires the earlier edges.
    if cursor["leaf"] in edges or any(row.get("subtype") == "compact_boundary" for row in records):
        return None
    # A command, continuation or queue receipt can depend on input evidence
    # before the cursor. Reclassify that branch with the full journal.
    if any(claude_steer(row) or (row.get("type") == "queue-operation" and row.get("deliveryId"))
           or (row.get("type") == "user" and (claude_interrupt_marker(row)
               or (row.get("message") or {}).get("content") == "(no content)"
               or (row.get("promptId") and local_command((row.get("message") or {}).get("content")))))
           for row in records):
        return None
    at = leaf
    branch = []
    while at != cursor["leaf"]:
        if not isinstance(at, str) or at not in edges:
            return None
        row = edges.pop(at)
        branch.append(row)
        at = row.get("parentUuid")
    custom = latest_title(records, "custom-title")
    title = custom or (None if cursor["custom"] else latest_title(records, "ai-title"))
    cwd = previous.get("cwd")
    dates = [previous.get("createdAtUnixMs"), previous.get("updatedAtUnixMs")]
    dates.extend(timestamp(row.get("timestamp")) for row in records)
    dates = [date for date in dates if date is not None]
    activity, version = native_activity(branch[::-1], records, previous.get("nativeActivity"),
                                        previous.get("contentVersion"), cursor["recordCount"])
    summary = {
        "nativeId": native_id,
        "title": {"source": "native", "text": title} if title else previous["title"],
        "cwd": session_cwd(([{"cwd": cwd}] if cwd else []) + records, os.path.basename(os.path.dirname(path))),
        "createdAtUnixMs": min(dates) if dates else None,
        "updatedAtUnixMs": max(dates) if dates else None,
        "nativeActivity": activity, "contentVersion": version,
    }
    return summary, leaf, bool(custom or cursor["custom"]), cursor["recordCount"] + len(records)


def through_boundary(file, size):
    # A running session may append while we are indexing. Keep a checkpoint
    # for the prefix we actually read, even when the next revision exists.
    remaining = size - file.tell()
    while remaining:
        line = file.readline(remaining)
        if not line:
            return
        remaining -= len(line)
        yield line


def observed_summary(path, native_id, runtime_id, seed=None):
    with open(path, "rb") as file:
        status = os.fstat(file.fileno())
        revision = file_revision(status)
        device, inode, size = str(status.st_dev), str(status.st_ino), status.st_size
        cursor = seed["cursor"] if seed else None
        extended = None
        if (cursor and (device, inode) == (cursor["device"], cursor["inode"])
                and 0 < cursor["size"] < size
                and prefix_boundary(file, cursor["size"]) == cursor["boundary"]):
            file.seek(cursor["size"])
            extended = extend_summary(path, native_id, list(summary_records(through_boundary(file, size))), seed)
        if extended:
            item, leaf, custom, record_count = extended
        else:
            file.seek(0)
            records = list(summary_records(through_boundary(file, size)))
            record_count = len(records)
            state = {}
            item = history(path, native_id, runtime_id, records=records, summary_state=state)
            leaf = last_leaf(records) if state.get("first_user") else None
            custom = bool(latest_title(records, "custom-title"))
        boundary = prefix_boundary(file, size) if leaf else None
        observation = {"resumed": bool(extended)}
        current = os.stat(path)
        if revision == file_revision(current) or (
                (status.st_dev, status.st_ino) == (current.st_dev, current.st_ino) and size < current.st_size):
            observation["revision"] = revision
            if boundary:
                observation["cursor"] = dict(device=device, inode=inode, size=size,
                                             boundary=boundary, leaf=leaf, custom=custom, recordCount=record_count)
        return item, observation


def indexed_paths(roots, paths):
    # Locators come only from this runtime's live directory. A symlink or
    # replacement between enumeration and a page read cannot widen its scope.
    found = {}
    for native_id, path in paths.items():
        name = native_id + ".jsonl"
        if not os.path.isabs(path) or os.path.basename(path) != name:
            continue
        for root in roots:
            relative = os.path.relpath(path, root)
            if relative.startswith("../") or "subagents" in relative.split("/") or os.path.join(root, relative) != path:
                continue
            if os.path.realpath(path) == os.path.join(os.path.realpath(root), relative) and os.path.isfile(path):
                found[name] = path
            break
    return found
