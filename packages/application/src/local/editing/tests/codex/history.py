#!/usr/bin/env python3
"""Serve the same turn sequence through both Codex history formats."""
import json
import sys
from pathlib import Path

if "--version" in sys.argv:
    print("codex-cli 0.180.0")
    sys.exit(0)

data = json.loads(Path(__file__).with_name("history.json").read_text())
thread = data["thread"]
turns = data["turns"]
items = [{"turnId": turn["id"], "item": item}
         for turn in turns for item in turn["items"]]
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request["method"]
    result = {}
    if method == "thread/read":
        result = {"thread": dict(thread)}
        if request["params"].get("includeTurns"):
            result["thread"]["turns"] = turns
    elif method == "thread/items/list":
        selected = request["params"].get("turnId")
        result = {"data": [i for i in items if selected is None or i["turnId"] == selected],
                  "nextCursor": None}
    elif method == "thread/turns/list":
        params = request["params"]
        ordered = turns[::-1] if params["sortDirection"] == "desc" else turns
        start = int(params.get("cursor") or 0)
        end = start + params["limit"]
        result = {"data": [dict(t, items=[], itemsView="notLoaded") for t in ordered[start:end]],
                  "nextCursor": str(end) if end < len(ordered) else None}
    print(json.dumps({"id": request["id"], "result": result}), flush=True)
