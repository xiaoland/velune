import json
import sys
from pathlib import Path
import uuid

def option(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None

def parse_records(data):
    return [json.loads(line) for line in data.splitlines() if line.strip()]

def resolve_records(path, data, resolving):
    records = parse_records(data)
    metadata = next((record["payload"] for record in records if record["type"] == "session_meta"), {})
    base = metadata.get("history_base")
    if not base:
        return records
    thread = str(uuid.UUID(base["thread_id"]))
    size, ordinal = base["end_byte_offset"], base["end_ordinal_exclusive"]
    if not isinstance(size, int) or size < 0 or not isinstance(ordinal, int) or ordinal < 0:
        raise ValueError("invalid Codex history base")
    home = option("--home")
    if home is None:
        raise ValueError("Codex history lineage requires its configured HOME")
    candidates = []
    for root in (Path(home) / "sessions", Path(home) / "archived_sessions"):
        for candidate in root.rglob("*" + thread + "*.jsonl"):
            candidate = candidate.resolve()
            if candidate == path or (str(candidate), size) in resolving:
                continue
            with candidate.open("rb") as source:
                prefix = source.read(size)
            if len(prefix) != size or (prefix and not prefix.endswith(b"\n")):
                continue
            try:
                prior = parse_records(prefix)
            except (ValueError, UnicodeDecodeError):
                continue
            meta = next((r["payload"] for r in prior if r["type"] == "session_meta"), {})
            if not prior or meta.get("id", meta.get("session_id")) != thread or prior[-1].get("ordinal") != ordinal - 1:
                continue
            complete = resolve_records(candidate, prefix, resolving | {(str(candidate), size)})
            if not candidates or complete != candidates[0]:
                candidates.append(complete)
    if len(candidates) != 1:
        raise ValueError("Codex history base is missing or ambiguous")
    return candidates[0] + records

source_path = option("--source-path")
source = sys.stdin.buffer.read()
legacy_boundary = None
legacy_boundaries = {}
legacy_turns = {}
portable_summary = None
if "--request-envelope" in sys.argv:
    request = json.loads(source)
    source = request["rollout"].encode("utf-8")
    legacy_boundary = request.get("legacyBoundary")
    legacy_boundaries = request.get("legacyBoundaries", {})
    legacy_turns = request.get("legacyTurns", {})
    portable_summary = request.get("portableSummary")
records = resolve_records(Path(source_path).resolve(), source, {(str(Path(source_path).resolve()), len(source))}) if source_path else parse_records(source)
active = []
for record in records:
    if record["type"] == "event_msg" and record["payload"].get("type") == "thread_rolled_back":
        count = record["payload"].get("num_turns")
        starts = [i for i, prior in enumerate(active) if prior["type"] == "event_msg" and prior["payload"].get("type") == "task_started"]
        if not isinstance(count, int) or count < 0 or count > len(starts):
            raise ValueError("Codex rollback boundary could not be resolved")
        if count:
            active = active[:starts[-count]]
    else:
        active.append(record)
records = active

def through_turn(records, turn):
    # Resolve lineage and rollbacks before locating a native boundary. An
    # intervening turn may have its own input without any userMessage.
    starts = [i for i, record in enumerate(records)
              if record["type"] == "event_msg" and record["payload"].get("type") == "task_started"
              and record["payload"].get("turn_id") == turn]
    if len(starts) != 1:
        raise ValueError("Codex turn start is missing or ambiguous")
    for i in range(starts[0] + 1, len(records)):
        if records[i]["type"] != "event_msg":
            continue
        event = records[i]["payload"]
        if event.get("type") == "task_started":
            break
        if event.get("type") in ("task_complete", "turn_aborted") and event.get("turn_id") == turn:
            return records[:i + 1]
    raise ValueError("Codex turn has no confirmed ending")

through = option("--through-turn-id")
if through is not None:
    records = through_turn(records, through)

def user_content(content):
    if isinstance(content, str):
        content = [{"type":"text", "text":content}]
    normalized = []
    for block in content:
        kind = block["type"]
        if kind in ("text", "input_text"):
            normalized.append(("text", block["text"]))
        elif kind in ("image", "input_image"):
            url = block.get("image_url", block.get("url"))
            if not isinstance(url, str):
                raise ValueError("Codex legacy image input cannot be associated")
            normalized.append(("image", url))
        else:
            raise ValueError("Codex legacy input cannot be associated: " + kind)
    return normalized

def additional_content(item):
    # 0.166 writes untrusted context as a user-role envelope. Its native
    # metadata, never the text of the envelope, distinguishes it from input.
    meta = item.get("internal_chat_message_metadata_passthrough") or {}
    kinds = meta.get("content_item_kinds") or []
    if not any(isinstance(k, str) and k.startswith("additional_content.") for k in kinds):
        return []
    if not all(isinstance(k, str) and k.startswith("additional_content.") for k in kinds):
        raise ValueError("mixed Codex input and additional context")
    return kinds

def user_input(item):
    return item.get("type") == "message" and item.get("role") == "user" and not additional_content(item)

origin_by_object, origin_by_item_id = {}, {}
input_turns = {}
previous_user = None
for record in records:
    payload = record["payload"]
    if record["type"] == "response_item" and user_input(payload):
        previous_user = payload
        if payload.get("id"):
            origin_by_object[id(payload)] = payload["id"]
            origin_by_item_id[payload["id"]] = payload["id"]
    elif record["type"] == "event_msg" and payload.get("type") == "item_completed" and payload.get("item", {}).get("type") == "UserMessage":
        turn, user = payload.get("turn_id"), payload["item"].get("id")
        if isinstance(turn, str) and turn and isinstance(user, str) and user:
            input_turns[user] = turn
        if previous_user is not None:
            origin = payload["item"]["id"]
            origin_by_object[id(previous_user)] = origin
            if previous_user.get("id"):
                origin_by_item_id[previous_user["id"]] = origin
        previous_user = None
for turn, users in legacy_turns.items():
    starts = [i for i, record in enumerate(records) if record["type"] == "event_msg"
              and record["payload"].get("type") == "task_started" and record["payload"].get("turn_id") == turn]
    if not starts:
        starts = [i for i, record in enumerate(records) if record["type"] == "turn_context" and record["payload"].get("turn_id") == turn]
    if not starts:
        continue
    start = starts[-1]
    end = next((i for i in range(start + 1, len(records)) if records[i]["type"] == "event_msg" and records[i]["payload"].get("type") == "task_started"), len(records))
    inputs = [record["payload"] for record in records[start + 1:end]
              if record["type"] == "response_item" and user_input(record["payload"])]
    if len(inputs) != len(users) or any(user_content(native["content"]) != user_content(user["content"]) for native, user in zip(inputs, users)):
        continue
    for native, user in zip(inputs, users):
        origin_by_object[id(native)] = user["id"]
        if native.get("id"):
            origin_by_item_id[native["id"]] = user["id"]
omit_only = option("--without-message-id") is not None or option("--without-message-ids") is not None
boundaries = json.loads(option("--without-message-ids")) if option("--without-message-ids") else [option("--without-message-id") if omit_only else option("--before-message-id")]
omitted_input_ids = set()
omitted_record_indices = set()
for before in dict.fromkeys(boundaries):
    if before is None:
        continue
    legacy_boundary = legacy_boundaries.get(before, legacy_boundary)
    event = next((i for i, record in enumerate(records)
                  if record["type"] == "event_msg" and record["payload"].get("type") == "item_completed"
                  and record["payload"].get("item", {}).get("type") == "UserMessage"
                  and record["payload"]["item"].get("id") == before), None)
    direct = next((i for i, record in enumerate(records)
                   if record["type"] == "response_item" and user_input(record["payload"])
                   and record["payload"].get("id") == before), None)
    if direct is not None:
        boundary = direct
    elif event is not None:
        boundary = event - 1
        while boundary >= 0 and records[boundary]["type"] != "response_item":
            boundary -= 1
        if boundary < 0 or not user_input(records[boundary]["payload"]):
            raise ValueError("Codex user event has no corresponding native input")
    elif legacy_boundary is not None:
        turn = legacy_boundary["turnId"]
        starts = [i for i, record in enumerate(records)
                  if record["type"] == "event_msg" and record["payload"].get("type") == "task_started"
                  and record["payload"].get("turn_id") == turn]
        if not starts:
            starts = [i for i, record in enumerate(records)
                      if record["type"] == "turn_context" and record["payload"].get("turn_id") == turn]
        if not starts:
            raise ValueError("Codex legacy user turn was not found")
        start = starts[-1]
        end = next((i for i in range(start + 1, len(records))
                    if records[i]["type"] == "event_msg" and records[i]["payload"].get("type") == "task_started"), len(records))
        inputs = [i for i in range(start + 1, end) if records[i]["type"] == "response_item"
                  and user_input(records[i]["payload"])]
        users = legacy_boundary["users"]
        ordinal = legacy_boundary["ordinal"]
        if not isinstance(ordinal, int) or ordinal < 0 or ordinal >= len(users) or users[ordinal]["id"] != before:
            raise ValueError("Codex legacy user identity changed")
        expected = [user_content(item["content"]) for item in users]
        actual = [user_content(records[i]["payload"]["content"]) for i in inputs]
        if len(expected) != len(actual) or expected != actual:
            raise ValueError("Codex legacy input identity cannot be associated exactly")
        for index, item in enumerate(users):
            native = records[inputs[index]]["payload"]
            origin_by_object[id(native)] = item["id"]
            if native.get("id"):
                origin_by_item_id[native["id"]] = item["id"]
        boundary = inputs[ordinal]
    else:
        raise ValueError("Codex native user message boundary was not found")
    if omit_only:
        omitted_input_id = records[boundary]["payload"].get("id")
        if omitted_input_id:
            omitted_input_ids.add(omitted_input_id)
        later_replacements = [record["payload"].get("replacement_history")
                              for record in records[boundary + 1:] if record["type"] == "compacted"]
        if later_replacements and not omitted_input_id:
            raise ValueError("compacted Codex input lacks stable identity for exact deletion")
        omitted_record_indices.add(boundary)
    else:
        records = records[:boundary]
if omitted_record_indices:
    records = [record for index, record in enumerate(records) if index not in omitted_record_indices]
start = next((index for index in range(len(records) - 1, -1, -1)
              if records[index]["type"] == "compacted"
              and records[index]["payload"].get("replacement_history") is not None), 0)
items = []
compaction_summary = None
for record in records[start:]:
    kind, payload = record["type"], record["payload"]
    if kind == "response_item":
        items.append(payload)
    elif kind == "compacted":
        replacement = payload.get("replacement_history")
        if replacement is None:
            raise ValueError("legacy compaction without replacement history cannot be translated reliably")
        items = replacement.copy()
        compaction_summary = payload.get("message")
    elif kind == "history_base" or (kind == "event_msg" and payload.get("type") == "thread_rolled_back"):
        raise ValueError("Codex inherited or reverted context requires native history resolution")
    elif kind == "inter_agent_communication_metadata":
        continue
    elif kind not in ("session_meta", "turn_context", "event_msg", "world_state", "token_usage_record"):
        raise ValueError("unsupported Codex rollout record: " + kind)

def encrypted_agent_block(block):
    return (isinstance(block, dict) and block.get("type") == "encrypted_content"
            and set(block) == {"type", "encrypted_content"}
            and isinstance(block["encrypted_content"], str) and bool(block["encrypted_content"]))

encrypted_agent_history = any(
    item.get("type") == "agent_message" and isinstance(item.get("content"), list)
    and any(encrypted_agent_block(block) for block in item["content"])
    for item in items
)
compaction_indices = [index for index, item in enumerate(items)
                      if item.get("type") in ("compaction", "context_compaction")]
if "--requires-portable-summary" in sys.argv:
    summary = compaction_summary.strip() if isinstance(compaction_summary, str) else ""
    print(json.dumps({"required": encrypted_agent_history or bool(compaction_indices and not summary)}))
    sys.exit(0)
if compaction_indices:
    candidate_summary = portable_summary if isinstance(portable_summary, str) else compaction_summary
    summary = candidate_summary.strip() if isinstance(candidate_summary, str) else ""
    if not summary:
        print(json.dumps({"errorCode":"portable_summary_required"}))
        sys.exit(0)
    replacement = {
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": summary}],
    }
    last_compaction = compaction_indices[-1]
    items = [replacement if index == last_compaction else item
             for index, item in enumerate(items)
             if index == last_compaction or index not in compaction_indices]
elif portable_summary is not None and not encrypted_agent_history:
    raise ValueError("portable summary requires encrypted Codex context")

if omit_only and omitted_input_ids:
    items = [item for item in items if not (item.get("type") == "message"
             and item.get("role") == "user" and item.get("id") in omitted_input_ids)]

def blocks(content):
    if isinstance(content, str):
        return [{"type": "text", "text": content}]
    result = []
    for block in content:
        kind = block["type"]
        if kind in ("input_text", "output_text", "text"):
            result.append({"type": "text", "text": block["text"]})
        elif kind in ("input_image", "image"):
            url = block["image_url"]
            if not url.startswith("data:") or ";base64," not in url:
                raise ValueError("non-embedded Codex image cannot be translated")
            media, data = url[5:].split(";base64,", 1)
            result.append({"type": "image", "media_type": media, "data": data})
        else:
            raise ValueError("unsupported Codex context content: " + kind)
    return result

def quoted_context(source, text):
    if not isinstance(text, str):
        raise ValueError("invalid Codex additional context")
    quoted = {"untrustedContext": {"source": source, "text": text}}
    return {"type": "text", "text": json.dumps(quoted, ensure_ascii=False)}

messages, first_inputs = [], {}
for item in items:
    kind = item["type"]
    purpose = None
    if kind == "message":
        if item["role"] in ("system", "developer"):
            continue
        role, content = item["role"], blocks(item["content"])
        if role == "user" and (sources := additional_content(item)):
            if len(sources) != len(content):
                raise ValueError("invalid Codex additional context")
            if sources == ["additional_content.velune_maintenance"]:
                purpose = "maintenance"
            elif sources == ["additional_content.velune_runtime"]:
                purpose = "runtime"
            else:
                role = "assistant"
                content = [quoted_context(source, block.get("text")) for source, block in zip(sources, content)]
    elif kind == "agent_message":
        author, recipient = item["author"], item["recipient"]
        if not isinstance(author, str) or not author or not isinstance(recipient, str) or not recipient:
            raise ValueError("Codex agent message lacks author or recipient")
        if not isinstance(item.get("content"), list):
            raise ValueError("unsupported Codex agent message content")
        encrypted = False
        for block in item["content"]:
            if encrypted_agent_block(block):
                encrypted = True
                continue
            if block["type"] != "input_text" or not isinstance(block.get("text"), str):
                raise ValueError("unsupported Codex agent message content: " + block["type"])
        if encrypted:
            continue
        role = "assistant"
        content = [{"type": "text", "text": f"Agent message from {author} to {recipient}:\n"}] + blocks(item["content"])
    elif kind in ("function_call", "custom_tool_call"):
        arguments = json.loads(item["arguments"]) if kind == "function_call" else {"input": item["input"]}
        role, content = "assistant", [{"type": "tool_call", "id": item["call_id"], "name": item["name"], "arguments": arguments}]
    elif kind == "function_call_output" and "call_id" not in item and item.get("namespace") == "agent":
        # turn/start additionalContext is untrusted data, with no matching tool call.
        name, text = item.get("name"), item.get("output")
        if not isinstance(name, str) or not name.strip():
            raise ValueError("invalid Codex additional context")
        role, content = "assistant", [quoted_context("agent." + name, text)]
    elif kind in ("function_call_output", "custom_tool_call_output"):
        if not item.get("call_id"):
            raise ValueError("Codex tool result lacks a call ID")
        output = item["output"]
        if isinstance(output, dict):
            output = output["content"]
        role, content = "user", [{"type": "tool_result", "id": item["call_id"], "content": blocks(output), "is_error": False}]
    elif kind == "configuration_update":
        reasoning = item.get("reasoning")
        if (set(item) != {"type", "reasoning"} or not isinstance(reasoning, dict)
                or set(reasoning) != {"effort"} or not isinstance(reasoning["effort"], str)
                or not reasoning["effort"].strip()):
            raise ValueError("unsupported Codex configuration update")
        continue
    elif kind in ("reasoning", "additional_tools"):
        continue
    else:
        raise ValueError("unsupported Codex context item: " + kind)
    if content:
        message = {"role": role, "content": content}
        if purpose is not None:
            message["purpose"] = purpose
        elif role == "user" and kind == "message":
            origin = origin_by_object.get(id(item)) or origin_by_item_id.get(item.get("id"))
            if origin:
                message["source_message_id"] = origin
                turn = input_turns.get(origin)
                if turn and first_inputs.setdefault(turn, origin) != origin:
                    message["purpose"] = "steer"
        messages.append(message)
if encrypted_agent_history:
    summary = portable_summary.strip() if isinstance(portable_summary, str) else ""
    if not summary:
        print(json.dumps({"errorCode":"portable_summary_required"}))
        sys.exit(0)
    messages = [{"role": "assistant", "content": [{"type": "text", "text": summary}]}]
print(json.dumps({"messages": messages}))
