def claude_native_blocks(entry):
    content = (entry.get("message") or {}).get("content")
    return content if isinstance(content, list) else []


def claude_interrupt_marker(entry):
    return (entry.get("type") == "user" and "promptSource" not in entry and "turnPosition" not in entry
            and claude_native_blocks(entry) in (
                [{"type": "text", "text": "[Request interrupted by user]"}],
                [{"type": "text", "text": "[Request interrupted by user for tool use]"}]))


def claude_steer(entry):
    data = entry.get("attachment")
    if (entry.get("type") != "attachment" or not isinstance(data, dict)
            or data.get("type") != "queued_command" or data.get("commandMode") != "prompt"
            or data.get("rowSource") not in (None, "local")):
        return None
    source, delivery = data.get("source_uuid"), data.get("delivery_id")
    if not (isinstance(source, str) and source and isinstance(delivery, str) and delivery):
        return None
    return source, delivery


def claude_command_caveat(entry):
    return (entry.get("type") == "user" and entry.get("isMeta") and isinstance(entry.get("promptId"), str)
            and str((entry.get("message") or {}).get("content", "")).startswith("<local-command-caveat>"))


def claude_events(chain, records):
    """Classify one selected chain for reading, forking and model handoff.

    An attachment id identifies its journal row. Its source id identifies
    the actual input, which can occur more than once with identical text.
    Forked journals may contain the attachment but omit queue bookkeeping.
    """
    removed = {}
    for row in records:
        if row.get("type") != "queue-operation" or row.get("operation") != "remove":
            continue
        source, delivery = row.get("commandUuid"), row.get("deliveryId")
        if isinstance(source, str) and isinstance(delivery, str):
            removed.setdefault(source, {})[delivery] = row.get("reason")
    commands = {row["promptId"] for row in chain if claude_command_caveat(row)}
    seen = {r["uuid"] for r in chain if r.get("type") == "user"}
    prompt_id = None
    interrupted = False
    for entry in chain:
        role = entry.get("type")
        if queued := claude_steer(entry):
            source, delivery = queued
            if source in seen or (source in removed and removed[source].get(delivery) != "absorbed_mid_turn"):
                continue
            data = entry["attachment"]
            content = data.get("prompt")
            if not isinstance(content, (list, str)) or not content:
                continue
            if isinstance(content, list) and any(not isinstance(b, dict) or b.get("type") not in ("text", "image") for b in content):
                continue
            seen.add(source)
            yield dict(entry, type="user", uuid=source, _journal_uuid=entry["uuid"],
                       timestamp=data.get("timestamp", entry.get("timestamp")), message={"content": content}), "steer"
            continue
        if role != "user":
            if role == "assistant" and (entry.get("message") or {}).get("model") != "<synthetic>":
                interrupted = False
            yield entry, role
            continue
        content = (entry.get("message") or {}).get("content")
        if entry.get("isCompactSummary") or (entry.get("entrypoint") == "velune" and entry.get("veluneInput") == "maintenance"):
            kind = "maintenance"
        elif entry.get("isMeta") or isinstance(entry.get("refusedMessageId"), str):
            kind = "runtime"
        elif isinstance(entry.get("origin"), dict) and entry["origin"].get("kind") == "task-notification":
            kind = "notification"
        elif claude_interrupt_marker(entry) and (
                (prompt_id and entry.get("promptId") == prompt_id)
                or isinstance(entry.get("interruptedMessageId"), str)
                or entry.get("retiredByStop") is True
                or entry.get("retiredByNoPersonsInput") is True
                or entry.get("interruptedByShutdown") is True):
            kind, interrupted = "interrupt", True
        elif (interrupted and entry.get("promptSource") == "sdk" and content == "(no content)"
              and entry.get("turnAttributionKey") == entry["uuid"] and entry.get("turnPosition")):
            # An empty SDK continuation can be journaled as a bare placeholder.
            # A typed prompt is an array of input blocks even for identical text.
            kind, interrupted = "resume", False
        elif entry.get("entrypoint") == "velune" and entry.get("veluneInput") == "steer":
            kind = "steer"
        elif ("promptSource" not in entry and "turnPosition" not in entry
              and isinstance(entry.get("promptId"), str) and entry["promptId"] in commands
              and local_command(content) is not None):
            kind = "command"
        elif (any(block.get("type") == "tool_result" for block in claude_native_blocks(entry))
              and (isinstance(entry.get("sourceToolAssistantUUID"), str)
                   or not any(block.get("type") in ("text", "image") for block in claude_native_blocks(entry)))):
            kind = "tool"
        else:
            prompt_id, interrupted = entry.get("promptId"), False
            kind = "prompt"
        yield entry, kind


def claude_reading_chain(records, sidechain, overview_only=False):
    entries = {entry["uuid"]: entry for entry in records if isinstance(entry.get("uuid"), str) and bool(entry.get("isSidechain")) == sidechain}
    leaf = next((entry["uuid"] for entry in reversed(records) if entry.get("uuid") in entries and entry.get("type") in ("user", "assistant")), None)
    chain, seen, retained_parents = [], set(), {}
    while leaf in entries:
        if leaf in seen:
            raise ValueError("cycle in native session")
        seen.add(leaf)
        entry = entries[leaf]
        chain.append(entry)
        if entry.get("subtype") == "compact_boundary":
            kept = (entry.get("compactMetadata") or {}).get("preservedMessages") or {}
            ids = kept.get("allUuids") or kept.get("uuids") or []
            for before, after in zip(ids, ids[1:]):
                if before in entries and after in entries:
                    retained_parents[after] = before
            leaf = entry.get("logicalParentUuid") or entry.get("parentUuid")
        else:
            leaf = retained_parents.get(leaf, entry.get("parentUuid"))
    chain.reverse()
    if not overview_only:
        chain = claude_tool_result_branches(chain, entries, records)
    return entries, chain


def claude_tool_result_branches(chain, entries, records, after_boundary=None):
    order = {r.get("uuid"): i for i, r in enumerate(records) if "uuid" in r}
    floor = order[after_boundary] if after_boundary is not None else 0
    selected = {r["uuid"] for r in chain}
    calls, last_fragment = {}, {}
    for index, entry in enumerate(chain):
        if entry.get("type") != "assistant":
            continue
        message = entry.get("message", {})
        group = message.get("id") or entry["uuid"]
        last_fragment[group] = index
        for block in claude_native_blocks(entry):
            if block.get("type") == "tool_use":
                calls[block["id"]] = (entry["uuid"], group)
    present, frontiers, result_rows = set(), {}, {}
    for index, entry in enumerate(chain):
        for block in claude_native_blocks(entry) if entry.get("type") == "user" else []:
            if block.get("type") != "tool_result":
                continue
            tool = block.get("tool_use_id")
            present.add(tool)
            if tool in calls:
                group = calls[tool][1]
                position = order[entry["uuid"]]
                frontiers[group] = max(frontiers.get(group, -1), position)
                result_rows.setdefault(group, []).append((index, position))
    candidates = {}
    for entry in entries.values():
        if entry["uuid"] in selected or entry.get("type") != "user" or order[entry["uuid"]] < floor:
            continue
        for block in claude_native_blocks(entry):
            tool = block.get("tool_use_id")
            owner = calls.get(tool)
            if (block.get("type") == "tool_result" and tool not in present and owner
                    and entry.get("parentUuid") == owner[0]
                    and order[entry["uuid"]] <= frontiers.get(owner[1], -1)):
                candidates.setdefault(tool, []).append((entry, block))
    recovered = {}
    for matches in candidates.values():
        if len(matches) == 1:
            entry, block = matches[0]
            recovered.setdefault(entry["uuid"], (entry, []))[1].append(block)
    insertions = {}
    for entry, blocks in recovered.values():
        group = calls[blocks[0]["tool_use_id"]][1]
        position = order[entry["uuid"]]
        rows = [(index, ordinal) for index, ordinal in result_rows[group]
                if index > last_fragment[group]]
        following = [(index, ordinal) for index, ordinal in rows if ordinal > position]
        previous = [(index, ordinal) for index, ordinal in rows if ordinal < position]
        insertion = (min(following, key=lambda row: row[1])[0] if following else
                     max(previous, key=lambda row: row[1])[0] + 1 if previous else last_fragment[group] + 1)
        result = dict(entry, message=dict(entry["message"], content=blocks))
        insertions.setdefault(insertion, []).append((position, result))
    result = []
    for index in range(len(chain) + 1):
        result.extend(entry for _, entry in sorted(insertions.get(index, []), key=lambda item: item[0]))
        if index < len(chain):
            result.append(chain[index])
    return result


def claude_replay_entries(records, sidechain):
    entries = {r["uuid"]: r for r in records if "uuid" in r and bool(r.get("isSidechain")) == sidechain}
    leaf = next((r["uuid"] for r in reversed(records) if r.get("uuid") in entries and r.get("type") in ("user", "assistant")), None)
    return entries, leaf


def claude_replay_chain(entries, leaf):
    chain, seen = [], set()
    while leaf is not None:
        if leaf in seen or leaf not in entries:
            raise ValueError("incomplete native context branch")
        seen.add(leaf)
        entry = entries[leaf]
        chain.append(entry)
        leaf = entry.get("parentUuid")
    chain.reverse()
    for boundary in list(chain):
        if boundary.get("subtype") != "compact_boundary":
            continue
        meta = boundary.get("compactMetadata", {})
        kept = meta.get("preservedMessages")
        segment = meta.get("preservedSegment")
        if kept:
            ids, anchor = kept["uuids"], kept["anchorUuid"]
        elif segment:
            ids, anchor = [], segment["anchorUuid"]
            cursor = segment["tailUuid"]
            while True:
                if cursor not in entries or cursor in ids:
                    raise ValueError("invalid compact retained segment")
                ids.append(cursor)
                if cursor == segment["headUuid"]:
                    break
                cursor = entries[cursor].get("parentUuid")
            ids.reverse()
        else:
            continue
        insertion = next(i for i, entry in enumerate(chain) if entry["uuid"] == anchor) + 1
        retained = [entries[key] for key in ids if key not in {r["uuid"] for r in chain}]
        chain[insertion:insertion] = retained
    return chain


def claude_turn_end(path, records, sidechain, selected):
    detail = history(path, "", "", sidechain=sidechain, records=records)
    users = {m["id"] for m in detail["messages"] if m["role"] == "user"}
    for work in detail["executions"]["records"]:
        if work["kind"] != "UserTurn":
            continue
        last = next((mid for mid in reversed(work["message_ids"]) if mid in users), None)
        if selected == last and work.get("replay_through"):
            return work["replay_through"]
    raise ValueError("no complete Claude execution at the selected input")


def claude_prompt_rows(records, sidechain, allow_compacted):
    _, chain = claude_reading_chain(records, sidechain)
    prompts = {entry["uuid"]: entry.get("_journal_uuid", entry["uuid"])
               for entry, event in claude_events(chain, records) if event in ("prompt", "steer", "command")}
    # A destructive compaction without logicalParentUuid can leave prior rows
    # outside both chains. Omitting a real prior prompt is then a no-op. Such
    # rows must never become eligible cut points for a copy.
    if allow_compacted and chain and chain[0].get("subtype") == "compact_boundary":
        for row in records:
            if row is chain[0]:
                break
            if (row.get("type") == "user" and bool(row.get("isSidechain")) == sidechain
                    and not row.get("isMeta") and not row.get("isCompactSummary")
                    and isinstance(row.get("uuid"), str)):
                prompts.setdefault(row["uuid"], row["uuid"])
    return prompts


def claude_row_index(records, sidechain, identity):
    rows = [i for i, row in enumerate(records) if row.get("uuid") == identity
            and bool(row.get("isSidechain")) == sidechain]
    if len(rows) != 1:
        raise ValueError("ambiguous Claude replay endpoint")
    return rows[0]


def export_context(path, sidechain=False, before_message_id=None, without_message_ids=(),
                   through_message_id=None, expected_end=None):
    if sum((before_message_id is not None, bool(without_message_ids), through_message_id is not None)) > 1:
        raise ValueError("conflicting native context boundaries")
    with open(path, encoding="utf-8") as file:
        records = [json.loads(line) for line in file if line.strip()]
    # Queue acknowledgements can follow the selected endpoint. They still
    # decide which attachments on this prefix were actually consumed.
    journal = records
    if through_message_id is not None:
        end = claude_turn_end(path, records, sidechain, through_message_id)
        if expected_end is not None and end != expected_end:
            raise ValueError("Claude execution changed before export")
        # Rebuild from the original prefix when a later manual compaction
        # has removed the selected execution from the replayable branch.
        records = records[:claude_row_index(records, sidechain, end) + 1]
    if before_message_id is not None or without_message_ids:
        prompts = claude_prompt_rows(records, sidechain, bool(without_message_ids))
        requested = set(without_message_ids) if before_message_id is None else {before_message_id}
        if not requested <= prompts.keys():
            raise ValueError("native user prompt was not found on the selected branch")
    if before_message_id is not None:
        boundary = claude_row_index(records, sidechain, prompts[before_message_id])
        selected = records[boundary]
        records = records[:boundary]
        results = [b for b in claude_native_blocks(selected) if b.get("type") == "tool_result"]
        if results:
            records.append(dict(selected, message=dict(selected["message"], content=results)))
    entries, leaf = claude_replay_entries(records, sidechain)
    if before_message_id is not None and not results:
        leaf = selected.get("parentUuid")
    chain = claude_replay_chain(entries, leaf)
    compact = next((entry["uuid"] for entry in reversed(chain) if entry.get("subtype") == "compact_boundary"), None)
    chain = claude_tool_result_branches(chain, entries, records, after_boundary=compact)
    answered = {block.get("tool_use_id") for entry in chain
                for block in claude_native_blocks(entry)
                if block.get("type") == "tool_result"}
    interrupted = {entry["interruptedMessageId"] for entry in chain
                   if claude_interrupt_marker(entry) and isinstance(entry.get("interruptedMessageId"), str)}
    api_calls = {}
    for entry in chain:
        if entry.get("type") == "assistant":
            message = entry.get("message", {})
            for block in claude_native_blocks(entry):
                if block.get("type") == "tool_use":
                    api_calls.setdefault(message.get("id"), set()).add(block["id"])
    discarded = {identity for identity in interrupted if api_calls.get(identity)
                 and not api_calls[identity].intersection(answered)}

    def content_blocks(content, inside_tool_result=False):
        if isinstance(content, str):
            return [{"type": "text", "text": content}]
        result = []
        for block in content:
            kind = block["type"]
            if kind == "text":
                result.append({"type": "text", "text": block["text"]})
            elif kind == "image" and block["source"]["type"] == "base64":
                result.append({"type": "image", "media_type": block["source"]["media_type"], "data": block["source"]["data"]})
            elif kind == "tool_use":
                result.append({"type": "tool_call", "id": block["id"], "name": block["name"], "arguments": block["input"]})
            elif kind == "tool_result":
                result.append({"type": "tool_result", "id": block["tool_use_id"], "content": content_blocks(block.get("content", ""), inside_tool_result=True), "is_error": block.get("is_error", False)})
            elif kind == "tool_reference" and inside_tool_result and isinstance(block.get("tool_name"), str) and block["tool_name"].strip():
                result.append({"type": "text", "text": "Tool reference: " + block["tool_name"]})
            elif kind not in ("thinking", "redacted_thinking"):
                raise ValueError("unsupported Claude context block: " + kind)
        return result
    messages, assistant_fragments = [], {}
    omitted = set(without_message_ids)
    has_turn_input = False
    for entry, event in claude_events(chain, journal):
        # Removing the initiating prompt must not attach the remaining
        # inputs to a different execution when this context is imported.
        if event in ("prompt", "command", "maintenance"):
            has_turn_input = False
        if entry.get("type") not in ("user", "assistant") or entry.get("isApiErrorMessage"):
            continue
        if entry.get("type") == "assistant" and entry.get("message", {}).get("id") in discarded:
            continue
        if entry.get("isVisibleInTranscriptOnly") and not entry.get("isCompactSummary"):
            continue
        content = entry["message"]["content"]
        if event in ("command", "resume"):
            continue
        blocks = content_blocks(content)
        if entry["uuid"] in omitted and entry["type"] == "user":
            if not any(block["type"] in ("text", "image") for block in blocks):
                raise ValueError("selected native entry has no human prompt")
            blocks = [block for block in blocks if block["type"] == "tool_result"]
        if blocks:
            api_id = entry["message"].get("id") if entry["type"] == "assistant" else None
            if api_id and api_id in assistant_fragments:
                assistant_fragments[api_id]["content"].extend(blocks)
                continue
            if event in ("tool", "runtime", "notification", "interrupt", "maintenance"):
                # A tool receipt can carry system reminders or approval feedback
                # beside results. Preserve their order without inventing a prompt.
                current = None
                for block in blocks:
                    purpose = None if block["type"] == "tool_result" else (
                        "maintenance" if event == "maintenance" else "runtime")
                    if current is None or current.get("purpose") != purpose:
                        current = {"role": "user", "content": []}
                        if purpose:
                            current["purpose"] = purpose
                        messages.append(current)
                    current["content"].append(block)
                continue
            message = {"role": entry["type"], "content": blocks}
            if entry["type"] == "user" and any(block["type"] in ("text", "image") for block in blocks):
                message["source_message_id"] = entry["uuid"]
                if event == "steer" and has_turn_input:
                    message["purpose"] = "steer"
                has_turn_input = True
            messages.append(message)
            if api_id:
                assistant_fragments[api_id] = message
    for message in assistant_fragments.values():
        message["content"] = ([block for block in message["content"] if block["type"] != "tool_call"]
                              + [block for block in message["content"] if block["type"] == "tool_call"])
    return {"messages": messages}


class ClaudePromptCache:
    # Native journal fragments carry cumulative usage for the same response.
    # Keep the last known tier through reads; never assume a tier for a write.
    def __init__(self):
        self.model = None
        self.cache = None
        self.response = None
        self.creation = None

    def observe(self, model, response, usage, at):
        if self.model != model:
            self.model, self.cache = model, None
            self.response = None
        if self.response != response:
            self.response, self.creation = response, None
        if not isinstance(usage, dict):
            return
        written = usage.get("cache_creation_input_tokens")
        if type(written) is int and written > 0:
            creation = usage.get("cache_creation")
            if isinstance(creation, dict):
                self.creation = self.creation or {}
                for key, count in creation.items():
                    if type(count) is int:
                        self.creation[key] = max(count, self.creation.get(key, 0))
            creation = self.creation or {}
            ttl = next((seconds for key, seconds in (
                ("ephemeral_5m_input_tokens", 300), ("ephemeral_1h_input_tokens", 3600))
                if type(creation.get(key)) is int and creation[key] > 0), None)
        elif type(usage.get("cache_read_input_tokens")) is int and usage["cache_read_input_tokens"] > 0:
            ttl = self.cache["ttlSeconds"] if self.cache else None
        else:
            return
        self.cache = dict(ttlSeconds=ttl, expiresAtUnixMs=at + ttl * 1000) if ttl and at is not None else None

    def compact(self):
        self.cache, self.response, self.creation = None, None, None

    def apply(self, prompt):
        if prompt is not None and self.model is not None:
            usage = prompt.setdefault("turn_usage", {})
            usage["contextModel"] = self.model
            usage["promptCache"] = self.cache
