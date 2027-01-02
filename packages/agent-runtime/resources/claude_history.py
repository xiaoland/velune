import itertools
import datetime
import io
import json
import os
import re
import sys
import uuid

AGENT_ID = re.compile(r"[A-Za-z0-9_-]+")
SESSION_UUID = re.compile(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
CONTINUATION_TAIL_BYTES = 65536

def timestamp(value):
    if not isinstance(value, str):
        return None
    try:
        return int(datetime.datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp() * 1000)
    except ValueError:
        return None

def tool_output(content):
    """Readable tool output. Inline image bytes stay in the provider's file: nobody can read
    base64, yet screenshots used to be most of what every re-read carried across the bridge.
    Mirrors `tool_output` in native/claude/blocks.rs; both pass resources/claude_tool_output.json."""
    if content is None or isinstance(content, str):
        return content
    if not isinstance(content, list):
        return json.dumps(content, ensure_ascii=False)
    parts = []
    for item in content:
        kind = item.get("type") if isinstance(item, dict) else None
        source = (item.get("source") or {}) if kind == "image" else {}
        if kind == "text" and isinstance(item.get("text"), str):
            parts.append(item["text"])
        elif isinstance(source, dict) and isinstance(source.get("data"), str):
            kilobytes = max(1, (len(source["data"]) * 3 // 4 + 1023) // 1024)
            parts.append("[图片 %s，%d KB]" % (source.get("media_type") or "image", kilobytes))
        else:
            parts.append(json.dumps(item, ensure_ascii=False, separators=(",", ":")))
    return "\n".join(parts)


def blocks(content, agent=None):
    if isinstance(content, str):
        return [{"kind": "text", "text": content}] if content.strip() else []
    result = []
    for block in content if isinstance(content, list) else []:
        kind = block.get("type")
        if kind in ("text", "thinking") and not (block.get(kind) or "").strip():
            continue
        if kind == "text":
            result.append({"kind": "text", "text": block.get("text", "")})
        elif kind == "image" and (block.get("source") or {}).get("type") == "base64":
            result.append({"kind": "image", "media_type": block["source"].get("media_type"),
                           "source": {"kind": "data", "data": block["source"].get("data", "")}})
        elif kind == "thinking":
            result.append({"kind": "reasoning", "text": block.get("thinking", "")})
        elif kind in ("tool_use", "tool_result"):
            output = block.get("content") if kind == "tool_result" else None
            result.append({"kind": "tool", "tool_id": block.get("id", block.get("tool_use_id")),
                           "title": block.get("name", "工具结果"),
                           "state": "failed" if block.get("is_error") else ("completed" if kind == "tool_result" else "running"),
                           "output": tool_output(output),
                           "conversation_id": agent if kind == "tool_result" else None})
    return result


def describe_tools(content, native):
    inputs = {b.get("id"): b.get("input") for b in native if b.get("type") == "tool_use"}
    actions = {"Read": "read", "Bash": "command", "Edit": "edit", "Write": "edit", "MultiEdit": "edit"}
    for block in content:
        action = actions.get(block.get("title")) if block["kind"] == "tool" else None
        target = (inputs.get(block.get("tool_id")) or {}).get("command" if action == "command" else "file_path")
        if action and isinstance(target, str) and target:
            block["activity"] = {"action": action, "paths": [] if action == "command" else [target]}
            block["title"] = target if action == "command" else block["title"]


def tag(text, name):
    match = re.search(r"<%s>(.*?)</%s>" % (name, name), text, re.S)
    return match.group(1).strip() if match else None


def local_command(content):
    if isinstance(content, list) and len(content) == 1 and isinstance(content[0], dict) and content[0].get("type") == "text":
        content = content[0].get("text")
    if not isinstance(content, str):
        return None
    text = content.lstrip()
    for name in ("local-command-stdout", "local-command-stderr"):
        if text.startswith("<%s>" % name):
            return "output", tag(content, name) or None
    if text.startswith("<command-name>") or text.startswith("<command-message>"):
        name = tag(content, "command-name") or "/" + (tag(content, "command-message") or "")
        return "input", " ".join(part for part in (name, tag(content, "command-args")) if part)
    return None


def notification(text, link):
    status = tag(text, "status")
    return {"kind": "tool", "tool_id": tag(text, "tool-use-id"), "title": "任务通知",
            "state": "completed" if status == "completed" else "failed",
            "output": tag(text, "result") or tag(text, "summary") or text, "conversation_id": link(tag(text, "task-id"))}


def notification_blocks(content, link):
    projected = blocks(content)
    for index, block in enumerate(projected):
        if block["kind"] == "text":
            text = block["text"]
            task = tag(text, "task-notification")
            projected[index] = notification(task, link) if task else {"kind": "notice", "text": text}
    return projected


TITLE_FIELDS = {"custom-title": "customTitle", "ai-title": "aiTitle"}


def session_title(records):
    rows = records if isinstance(records, list) else list(records)
    return latest_title(rows, "custom-title") or latest_title(rows, "ai-title")


def title_records(path):
    with open(path, encoding="utf-8") as file:
        for line in file:
            if '"ai-title"' not in line and '"custom-title"' not in line:
                continue
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                if not line.endswith("\n"):
                    break
                raise
            if isinstance(record, dict):
                yield record


def journal_records(lines):
    for line in lines:
        if isinstance(line, bytes):
            try:
                line = line.decode("utf-8")
            except UnicodeDecodeError:
                if not line.endswith(b"\n"):
                    break
                raise
        if line.strip():
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                if not line.endswith("\n"):
                    break
                raise
            if isinstance(record, dict):
                yield record


def read_turn_usage(path, native_id, anchor, limit):
    if type(limit) is not int or not 1 <= limit <= 8 * 1024 * 1024:
        raise ValueError("invalid tail limit")
    with open(path, "rb") as file:
        offset = max(file.seek(0, os.SEEK_END) - limit, 0)
        boundary = int(offset != 0)
        file.seek(offset - boundary)
        data = file.read(limit + boundary)
    if offset:
        _, _, data = data.partition(b"\n")
    records = list(journal_records(io.StringIO(data.decode("utf-8"))))
    detail = history(path, native_id, "", records=records)
    if not any(record["outcome"] is not None and anchor in record["message_ids"]
               for record in detail["executions"]["records"]):
        return None
    return next((row.get("turn_usage") for row in detail["messages"]
                 if row["id"] == anchor and row["role"] == "user"), None)


def history(path, native_id, runtime_id, sidechain=False, records=None, summary_state=None):
    overview_only = summary_state is not None
    session = native_id.split("/")[0]
    agents = os.path.dirname(path) if sidechain else os.path.join(os.path.dirname(path), session, "subagents")

    def link(agent_id):
        if not isinstance(agent_id, str) or not AGENT_ID.fullmatch(agent_id):
            return None
        if not os.path.isfile(os.path.join(agents, "agent-%s.jsonl" % agent_id)):
            return None
        return "%s:%s/agent-%s" % (runtime_id, session, agent_id)

    if records is None:
        with open(path, encoding="utf-8") as file:
            records = list(journal_records(file))
    modes, mode = {}, None
    for record in records:
        if record.get("type") == "permission-mode" and isinstance(record.get("permissionMode"), str):
            mode = record["permissionMode"]
        elif record.get("type") == "user" and isinstance(record.get("uuid"), str):
            modes[record["uuid"]] = mode
    entries, chain = claude_reading_chain(records, sidechain, overview_only)
    # A journal can split one native assistant response across several rows.
    response_facts = {}
    for row in chain:
        if row.get("type") != "assistant":
            continue
        native = row.get("message") or {}
        key = native.get("id") or row.get("uuid")
        facts = response_facts.setdefault(key, {"tool": False, "stop": None})
        facts["tool"] |= any(block.get("type") == "tool_use" for block in claude_native_blocks(row))
        if native.get("stop_reason") is not None:
            facts["stop"] = native["stop_reason"]
    messages, first_user, calls, turn = [], None, {}, None
    prompt, usages, can_resume = None, {}, False
    executions, execution = [], None
    post_compact_tokens = None
    cache = ClaudePromptCache()
    compaction = None
    safety_stopped = False
    api_failures = []
    for entry, event in claude_events(chain, records):
        role = entry.get("type")
        if overview_only and (role != "user" or "message" not in entry):
            continue
        if role == "system" and entry.get("subtype") == "compact_boundary":
            post_compact_tokens = (entry.get("compactMetadata") or {}).get("postTokens")
            cache.compact()
            messages.append({"id": entry["uuid"], "role": "system", "completed": True,
                             "timestamp_unix_ms": timestamp(entry.get("timestamp")),
                             "blocks": [{"kind": "contextCompaction", "text": "上下文已压缩"}]})
            compaction = messages[-1]
            if (entry.get("compactMetadata") or {}).get("trigger") == "manual":
                executions.append({"id": "claude-history:" + entry["uuid"],
                                   "kind": "ContextMaintenance", "message_ids": [entry["uuid"]],
                                   "membership": "Native", "outcome": "completed"})
                execution = None
            elif execution is not None:
                execution["message_ids"].append(entry["uuid"])
            continue
        if role not in ("user", "assistant"):
            continue
        if event == "resume":
            continue
        if event == "maintenance":
            summary = "\n\n".join(b["text"] for b in blocks(entry.get("message", {}).get("content")) if b["kind"] == "text")
            if summary and compaction is not None:
                compaction["blocks"][0]["text"] = "上下文已压缩\n\n" + summary
            continue
        if role == "user" and isinstance(entry.get("refusedMessageId"), str):
            safety_stopped = True
            if execution is not None:
                execution["outcome"] = "failed"
                execution["replay_through"] = entry["uuid"]
            detail = [dict(kind="notice", text=b["text"]) for b in blocks(entry.get("message", {}).get("content")) if b["kind"] == "text"]
            messages.append(dict(id=entry["uuid"], role="system", completed=True,
                                 timestamp_unix_ms=timestamp(entry.get("timestamp")),
                                 blocks=[dict(kind="notice", text="Claude Code 响应被安全系统停止（refusal）。")] + detail))
            if execution is not None:
                execution["message_ids"].append(entry["uuid"])
            continue
        if role == "user" and entry.get("isMeta"):
            continue
        if event == "interrupt":
            if execution is not None:
                execution["replay_through"] = entry["uuid"]
                can_resume = True
                execution["outcome"] = "failed" if safety_stopped or api_failures else "cancelled"
            continue
        content = entry.get("message", {}).get("content")
        if event == "notification":
            task_blocks = notification_blocks(content, link)
            if task_blocks:
                messages.append({"id": entry["uuid"], "role": "tool", "completed": True,
                                 "timestamp_unix_ms": timestamp(entry.get("timestamp")), "blocks": task_blocks})
            continue
        command = local_command(content) if event == "command" else None
        if command is not None:
            kind, text = command
            if kind == "input" and text.split(" ", 1)[0] == "/compact":
                continue
            if kind == "output":
                if text:
                    messages.append({"id": entry["uuid"], "role": "system", "completed": True,
                                     "timestamp_unix_ms": timestamp(entry.get("timestamp")), "blocks": [{"kind": "notice", "text": text}]})
                continue
            content = text
        tool_response = event == "tool"
        if execution is not None and (role == "assistant" or tool_response):
            execution["replay_through"] = entry["uuid"]
        result = entry.get("toolUseResult")
        content = blocks(content, link(result.get("agentId")) if isinstance(result, dict) else None)
        if sidechain and role == "assistant":
            describe_tools(content, claude_native_blocks(entry))
        if role == "user":
            for block in [b for b in content if b["kind"] == "tool" and b["tool_id"] in calls]:
                calls.pop(block["tool_id"]).update({key: block[key] for key in ("state", "output", "conversation_id")})
                content.remove(block)
        else:
            calls.update((b["tool_id"], b) for b in content if b["kind"] == "tool" and b["tool_id"])
        model = entry.get("message", {}).get("model")
        stop = entry.get("message", {}).get("stop_reason")
        api_error = role == "assistant" and claude_api_error(entry)
        model_response = (
            role == "assistant" and not api_error
            and not (entry.get("isSynthetic") or entry.get("is_synthetic"))
            and not (isinstance(model, str) and model.startswith("<"))
        )
        model_progress = model_response and any(b["kind"] in ("text", "reasoning", "tool") for b in content)
        terminal = stop in ("end_turn", "stop_sequence")
        if role == "assistant" and execution is not None:
            if model_progress:
                if terminal:
                    safety_stopped = False
                if not safety_stopped:
                    for failure in api_failures:
                        failure["retry"] = {"kind": "recovered"}
                    api_failures.clear()
            if api_error:
                safety_stopped |= stop == "refusal"
                execution["outcome"] = "failed"
            elif model_response and not safety_stopped and not api_failures:
                if terminal:
                    execution["outcome"] = "completed"
                elif model_progress:
                    execution["outcome"] = None
        if api_error:
            details = [block["text"] for block in content if block["kind"] == "text"]
            if isinstance(entry.get("error"), str):
                details.append("Claude Code 错误类型：" + entry["error"])
            failure = {"kind": "runtimeFailure", "retry": None,
                       "detail": "\n".join(details) or "Claude Code 执行失败（上游未提供错误详情）。"}
            status = entry.get("api_error_status", entry.get("error_status"))
            if isinstance(status, int):
                failure["apiErrorStatus"] = status
            content = [failure]
            api_failures.extend(content)
        if role == "assistant" and turn is not None and "model" not in turn and isinstance(model, str) and not model.startswith("<"):
            turn["model"] = model
        if role == "assistant" and turn is not None and "effort" not in turn and isinstance(entry.get("effort"), str):
            turn["effort"] = entry["effort"]
        usage = entry.get("message", {}).get("usage")
        if model_response:
            response_id = entry["message"].get("id")
            if not isinstance(response_id, str) or not response_id:
                response_id = entry["uuid"]
            if isinstance(model, str) and not sidechain:
                cache.observe(model, response_id, usage, timestamp(entry.get("timestamp")))
            if isinstance(usage, dict):
                usages[response_id] = usage
                post_compact_tokens = None
            else:
                usages.setdefault(response_id, {})
        if not content:
            continue
        if api_error:
            can_resume = True
        elif role == "assistant" and isinstance(model, str) and not model.startswith("<"):
            can_resume = False
        display_role = role
        if api_error:
            display_role = "system"
        elif role == "user" and (tool_response or all(b["kind"] == "tool" for b in content)):
            display_role = "tool"
        message = {"id": entry["uuid"], "role": display_role,
                   "completed": True, "timestamp_unix_ms": timestamp(entry.get("timestamp")), "blocks": content}
        if model_response:
            facts = response_facts[entry["message"].get("id") or entry["uuid"]]
            if facts["tool"] or facts["stop"] == "tool_use":
                message["phase"] = "commentary"
            elif facts["stop"] in ("end_turn", "stop_sequence"):
                message["phase"] = "finalAnswer"
        if event == "steer":
            if execution is not None:
                # --resume-session-at cannot target an attachment.
                execution["replay_through"] = None
        elif display_role == "user":
            if first_user is None and command is None:
                first_user = next((b["text"] for b in content if b["kind"] == "text"), None)
            if overview_only:
                if not messages:
                    messages.append(message)
                if first_user is not None:
                    break
                continue
            execution = {"id": "claude-history:" + message["id"], "kind": "UserTurn", "message_ids": [],
                         "membership": "Native", "replay_through": entry["uuid"], "outcome": None}
            executions.append(execution)
            can_resume = False
            safety_stopped = False
            api_failures.clear()
            compaction = None
            parent = entries.get(entry.get("parentUuid"))
            while parent is not None and parent.get("type") not in ("user", "assistant"):
                parent = entries.get(parent.get("parentUuid"))
            if parent is not None:
                message["branch_point"] = parent["uuid"]
            mode = entry.get("permissionMode")
            mode = mode if isinstance(mode, str) else modes.get(entry["uuid"])
            turn = message["turn_settings"] = {"permissionMode": mode} if isinstance(mode, str) else {}
            close_turn(prompt, usages)
            if usages or post_compact_tokens is not None:
                cache.apply(prompt)
            if prompt is not None and isinstance(post_compact_tokens, int):
                prompt.setdefault("turn_usage", {})["contextTokens"] = post_compact_tokens
            post_compact_tokens = None
            prompt, usages = message, {}
        messages.append(message)
        if execution is not None:
            execution["message_ids"].append(message["id"])
    close_turn(prompt, usages)
    if usages or post_compact_tokens is not None:
        cache.apply(prompt)
    if prompt is not None and isinstance(post_compact_tokens, int):
        prompt.setdefault("turn_usage", {})["contextTokens"] = post_compact_tokens
    cost = next((r for r in reversed(records) if r.get("type") == "cost-state"), None)
    if prompt is not None and "turn_usage" in prompt and cost and cost.get("hasUnknownModelCost") is False \
            and isinstance(cost.get("totalCostUSD"), (int, float)) and cost["totalCostUSD"] > 0:
        prompt["turn_usage"]["sessionCostMicroUsd"] = round(cost["totalCostUSD"] * 1_000_000)
    title = meta_title(path) if sidechain else session_title(records)
    if title is not None:
        title = title.strip() or None
    first_user_message = next((message for message in messages if message["role"] == "user"), {})
    first_user_text = None
    for block in first_user_message.get("blocks", ()):
        if block["kind"] == "text":
            at = block["text"].rfind("\n\n[Velune 协作消息] ")
            if at >= 0:
                first_user_text = block["text"][at:]
                break
    if first_user is not None:
        first_user = " ".join(first_user.split())[:80] or None
    folder = os.path.dirname(os.path.dirname(agents)) if sidechain else os.path.dirname(path)
    cwd = session_cwd(records, os.path.basename(folder))
    dates = [value for r in records if (value := timestamp(r.get("timestamp"))) is not None]
    overview = {"nativeId": native_id, "title": ({"source":"native", "text":title} if title else {"source":"firstMessage", "text":first_user} if first_user else {"source":"untitled"}), "cwd": cwd,
            "firstUserText": first_user_text,
            "entrypoint": next((r["entrypoint"] for r in records if isinstance(r.get("entrypoint"), str)), None),
            "createdAtUnixMs": min(dates) if dates else None, "updatedAtUnixMs": max(dates) if dates else None}
    overview["nativeActivity"], overview["contentVersion"] = native_activity(chain, records)
    if overview_only:
        summary_state["first_user"] = first_user is not None
    else:
        overview.update(messages=messages, executions={"records": executions, "current": None}, canResume=can_resume)
    return overview


def close_turn(prompt, usages):
    if prompt is None or not usages:
        return
    def sum_counts(values):
        values = list(values)
        if not all(type(v) is int and v >= 0 for v in values):
            return None
        total = sum(values)
        return total if total <= 2**64 - 1 else None

    def total(key):
        return sum_counts(u.get(key) for u in usages.values())

    read, write, plain = total("cache_read_input_tokens"), total("cache_creation_input_tokens"), total("input_tokens")
    def thinking_count(usage):
        details = usage.get("output_tokens_details")
        return details.get("thinking_tokens") if isinstance(details, dict) else None

    thinking = sum_counts(thinking_count(u) for u in usages.values())
    last = list(usages.values())[-1]
    usage = {"inputTokens": sum_counts([plain, read, write]), "cacheReadTokens": read,
             "cacheWriteTokens": write, "outputTokens": total("output_tokens"),
             "reasoningTokens": thinking or None,
             "contextTokens": sum_counts(last.get(k) for k in
                 ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"))}
    if any(value is not None for value in usage.values()):
        prompt["turn_usage"] = usage


def meta_title(path):
    try:
        with open(path[:-6] + ".meta.json", encoding="utf-8") as file:
            meta = json.load(file)
    except (OSError, ValueError):
        return None
    if not isinstance(meta, dict):
        return None
    # Launch description first; the agent type keeps an unnamed agent readable.
    for key in ("description", "agentType"):
        title = meta.get(key)
        if isinstance(title, str) and title.strip():
            return title
    return None


def subagents(path):
    session = os.path.basename(path)[:-6]
    directory = os.path.join(os.path.dirname(path), session, "subagents")
    if os.path.islink(os.path.join(os.path.dirname(path), session)) or os.path.islink(directory) or not os.path.isdir(directory):
        return []
    found = []
    for name in sorted(os.listdir(directory)):
        agent = name[len("agent-"):-len(".jsonl")]
        candidate = os.path.join(directory, name)
        if name.startswith("agent-") and name.endswith(".jsonl") and AGENT_ID.fullmatch(agent) and os.path.isfile(candidate) and not os.path.islink(candidate):
            found.append(("%s/agent-%s" % (session, agent), candidate))
    return found


def session_cwd(records, folder):
    cwds = [r["cwd"] for r in records if isinstance(r.get("cwd"), str)]
    return next((cwd for cwd in reversed(cwds) if re.sub(r"[^A-Za-z0-9]", "-", cwd) == folder), cwds[0] if cwds else None)


def first_cwd(path):
    # Only a grouping hint. Never pull a large tool payload into the directory scan.
    try:
        with open(path, "rb") as file:
            lines = file.read(65536).split(b"\n")
    except OSError:
        return None
    records = []
    for line in lines[:200]:
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if isinstance(record, dict):
            records.append(record)
    return session_cwd(records, os.path.basename(os.path.dirname(path)))


def continuation_target(tail, truncated):
    if b'"continued-in"' not in tail:
        return None
    lines = tail.split(b"\n")
    if truncated:
        lines = lines[1:]
    target = None
    for line in lines:
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if not isinstance(record, dict):
            continue
        if record.get("type") == "continued-in" and isinstance(record.get("continuedInSessionId"), str):
            target = record["continuedInSessionId"]
        elif record.get("type") in ("user", "assistant"):
            target = None
    return target


def head_entrypoint(file):
    # The creating client is stamped on the first records, so the index can carry
    # origin evidence with the row instead of waiting for a full summary.
    file.seek(0)
    for line in file.read(32768).split(b"\n"):
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if isinstance(record, dict) and isinstance(record.get("entrypoint"), str):
            return record["entrypoint"]
    return None


def index_status(path):
    try:
        with open(path, "rb") as file:
            status = os.fstat(file.fileno())
            offset = max(0, status.st_size - CONTINUATION_TAIL_BYTES)
            if offset:
                file.seek(offset)
            tail = file.read(CONTINUATION_TAIL_BYTES)
            entrypoint = head_entrypoint(file)
    except OSError:
        # An existing unreadable journal still belongs in the index.
        return os.stat(path), None, None
    return status, continuation_target(tail, offset > 0), entrypoint


def sessions(roots, only=None):
    found = {}
    directories = list(reversed(roots))
    while directories:
        children = []
        try:
            with os.scandir(directories.pop()) as entries:
                for entry in entries:
                    if entry.is_symlink():
                        continue
                    name = entry.name
                    if entry.is_dir(follow_symlinks=False):
                        if name != "subagents":
                            children.append(entry.path)
                        continue
                    if not name.endswith(".jsonl") or (only and name != only + ".jsonl"):
                        continue
                    stem = name[:-6]
                    if not SESSION_UUID.fullmatch(stem):
                        try:
                            uuid.UUID(stem)
                        except ValueError:
                            continue
                    if name in found:
                        raise ValueError("ambiguous_session")
                    found[name] = entry.path
        except OSError:
            continue
        directories.extend(reversed(children))
    return found


def claude_api_error(entry):
    return (entry.get("isApiErrorMessage") is True or entry.get("is_api_error_message") is True
            or isinstance(entry.get("error"), str) or (entry.get("message") or {}).get("stop_reason") == "refusal")


def subagent_summary(native_id, candidate, parent):
    title = (meta_title(candidate) or "").strip()
    return {"nativeId": native_id, "parentNativeId": parent["nativeId"], "cwd": parent["cwd"],
            "title": {"source": "native", "text": title} if title else {"source": "untitled"},
            "createdAtUnixMs": None, "updatedAtUnixMs": None}


def file_revision(status):
    return f"{status.st_dev}:{status.st_ino}:{status.st_size}:{status.st_mtime_ns}:{status.st_ctime_ns}"


def preview_index(found, request):
    limit = request["limit"]
    if len(found) <= limit:
        return {"contractVersion": 1, "entries": []}
    included = (native_id + ".jsonl" for native_id in request["included"])
    excluded = {native_id + ".jsonl" for native_id in request["excluded"]}
    active = (name for name in found if name not in excluded)
    archived = (name for name in included if name in found)
    pins = indexed_jobs(request)
    candidates = preview_candidates(found, pins, archived, active, limit)
    entries = []
    # Bound how much history a cold preview reads.
    remaining_bytes = 8 * 1024 * 1024
    for name in dict.fromkeys(candidates):
        path = found.get(name)
        if path is None:
            continue
        native_id = name[:-6]
        try:
            with open(path, "rb") as file:
                status = os.fstat(file.fileno())
                if status.st_size > remaining_bytes:
                    continue
                remaining_bytes -= status.st_size
                contents = file.read(status.st_size + 1)
            if len(contents) != status.st_size:
                continue
            revision = file_revision(status)
            continued = continuation_target(
                contents[-CONTINUATION_TAIL_BYTES:], len(contents) > CONTINUATION_TAIL_BYTES
            )
            if continued is not None and continued + ".jsonl" in found:
                continue
            with io.StringIO(contents.decode("utf-8"), newline=None) as journal:
                records = list(summary_records(journal))
            item = history(path, native_id, request["runtimeId"], records=records, summary_state={})
            if revision == file_revision(os.stat(path)):
                entries.append({"nativeId": native_id, "path": path, "revision": revision, "summary": item})
        except (OSError, ValueError):
            continue
    return {"contractVersion": 1, "entries": index_job_pins(pins, entries)}


def main():
    request = json.load(sys.stdin)
    roots = request["roots"]
    if not roots or any(not os.path.isabs(root) for root in roots):
        raise ValueError("absolute session roots required")
    runtime_id = request["runtimeId"]
    operation = request["operation"]
    if operation == "set_pin":
        return set_job_pin(request)
    if operation == "background_output":
        return task_output(request)
    requested = request.get("nativeId")
    reads_one = operation in ("read", "turn_usage", "title", "contains_replay_message", "export_context", "export_context_without_many", "background_tasks")
    if operation == "summaries" and request.get("paths"):
        found = indexed_paths(roots, request["paths"])
    else:
        found = sessions(roots, requested.partition("/")[0] if reads_one else None)
    if operation == "preview_index":
        return preview_index(found, request)
    if operation == "index":
        entries, cwds = [], {}
        for name, path in found.items():
            try:
                status, continued, entrypoint = index_status(path)
            except OSError:
                continue
            if continued is not None and continued + ".jsonl" in found:
                continue
            entries.append({"nativeId": name[:-6], "path": path, "directory": os.path.dirname(path), "revision": file_revision(status),
                            "entrypoint": entrypoint,
                            "modifiedAtUnixMs": int(status.st_mtime * 1000),
                            "createdAtUnixMs": int(status.st_birthtime * 1000) if hasattr(status, "st_birthtime") else None})
        by_directory = {}
        for entry in entries:
            by_directory.setdefault(entry["directory"], []).append(entry)
        for directory, members in by_directory.items():
            # A file may start with records that carry no cwd; try the next newest few.
            members.sort(key=lambda item: item["modifiedAtUnixMs"], reverse=True)
            for member in members[:8]:
                cwds[directory] = first_cwd(os.path.join(directory, member["nativeId"] + ".jsonl"))
                if cwds[directory] is not None:
                    break
        for entry in entries:
            entry["cwd"] = cwds.get(entry.pop("directory"))
        return {"contractVersion": 1, "entries": index_job_pins(indexed_jobs(request), entries)}
    if operation == "summaries":
        result, failures, observations = [], [], {}
        for requested in request["nativeIds"]:
            session, _, agent = requested.partition("/")
            try:
                uuid.UUID(session)
                path = found.get(session + ".jsonl")
                if path is None:
                    continue
                if not agent:
                    item, observations[session] = observed_summary(
                        path, session, runtime_id, request.get("seeds", {}).get(session))
                    result.append(item)
                    continue
                candidate = dict(subagents(path)).get(requested)
                if candidate is not None:
                    result.append(subagent_summary(requested, candidate, {"nativeId": session, "cwd": first_cwd(path)}))
            except (ValueError, OSError) as error:
                failures.append({"code": "provider_read", "detail": type(error).__name__})
        return {"contractVersion": 1, "sessions": result, "failures": failures, "observations": observations}
    if reads_one:
        session, _, agent = requested.partition("/")
        uuid.UUID(session)
        if agent and not (agent.startswith("agent-") and AGENT_ID.fullmatch(agent[len("agent-"):])):
            raise ValueError("invalid sub-agent id")
        path = found.get(session + ".jsonl")
        if path is not None and agent:
            path = dict(subagents(path)).get(requested)
        if path is None:
            return {"error": {"code": "session_not_found"}}
        if operation == "background_tasks":
            return task_transcript(path, request)
        if operation == "turn_usage":
            usage = read_turn_usage(path, requested, request["anchorId"], request["tailBytes"])
            return {"contractVersion": 1, "nativeId": requested, "usage": usage}
        if operation == "title":
            title = meta_title(path) if agent else session_title(title_records(path))
            return {"title": title}
        if operation == "contains_replay_message":
            with open(path, encoding="utf-8") as file:
                records = [json.loads(line) for line in file if line.endswith("\n") and line.strip()]
            entries, leaf = claude_replay_entries(records, bool(agent))
            boundary = request["beforeMessageId"]
            selected = request.get("throughMessageId")
            if sum(row.get("uuid") == boundary and bool(row.get("isSidechain")) == bool(agent)
                   for row in records) != 1:
                return {"found": False}
            if selected and claude_turn_end(path, records, bool(agent), selected) != boundary:
                return {"found": False}
            return {"found": any(entry["uuid"] == boundary for entry in claude_replay_chain(entries, leaf))}
        if operation == "export_context":
            return export_context(path, sidechain=bool(agent), before_message_id=request.get("beforeMessageId"),
                                  through_message_id=request.get("throughMessageId"), expected_end=request.get("expectedEnd"))
        if operation == "export_context_without_many":
            return export_context(path, sidechain=bool(agent), without_message_ids=request["withoutMessageIds"])
        revision = file_revision(os.stat(path))
        if revision == request.get("knownRevision"):
            return {"contractVersion": 1, "nativeId": requested, "unchanged": True}
        detail = history(path, requested, runtime_id, sidechain=bool(agent))
        overview = {key: detail[key] for key in ("nativeId", "title", "cwd", "createdAtUnixMs", "updatedAtUnixMs", "firstUserText", "entrypoint", "nativeActivity", "contentVersion")}
        if agent:
            overview = subagent_summary(requested, path, {"nativeId": session, "cwd": detail["cwd"]})
        return {"contractVersion": 1, "history": detail, "summary": overview, "revision": revision}
    raise ValueError("unknown operation")

try:
    print(json.dumps(main(), ensure_ascii=False))
except Exception as error:
    print(json.dumps({"error": {"code": "provider_read", "detail": type(error).__name__}}))
    sys.exit(1)
