#!/usr/bin/python3 -S
import json
import sys
from pathlib import Path

assert sys.argv[1:] == ["acp"]
root = Path(__file__).parent
primary = None
model = "native"
level = "brief"
mode = "accept-edits"


def reply(request_id, **fields):
    print(json.dumps(dict(jsonrpc="2.0", id=request_id, **fields)), flush=True)


def options():
    return [dict(type="select", id=key, name=key, currentValue=current,
                 options=[dict(name=x, value=x) for x in values])
            for key, current, values in [
                ("mode", mode, ["ask", "accept-edits", "plan"]),
                ("model", model, ["native", "configured"]),
                ("thought_level", level, ["brief", "full"] if model == "configured" else ["brief"])
            ]]


for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    params = request.get("params", {})
    if "id" not in request:
        continue
    rid = request["id"]
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {
            "loadSession": True, "mcpCapabilities": {"http": True},
            "sessionCapabilities": {"list": {}, "close": {}},
            "_meta": {"cognition.ai/midTurnPrompts": True}}}
    elif method == "session/list":
        result = {"sessions": [{"sessionId": "work", "cwd": str(root), "title": "test"}]
                   if (root / "prompts").exists() else []}
    elif method == "session/load":
        assert params["sessionId"] == "work"
        model, level = "configured", "full"
        for kind, text in [("user", "interrupt"), ("agent", "started")]:
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "work", "update": {"sessionUpdate": kind + "_message_chunk",
                "content": {"type": "text", "text": text}}}}), flush=True)
        if (root / "external").exists():
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "work", "update": {"sessionUpdate": "user_message_chunk",
                "content": {"type": "text", "text": "external"}}}}), flush=True)
        result = {"configOptions": options()}
    elif method == "session/new" and (root / "fail-catalog").exists():
        reply(rid, error={"code": -32010, "message": "catalog unavailable"})
        continue
    elif method == "session/new":
        result = {"sessionId": "work", "configOptions": options()}
    elif method == "session/set_config_option":
        if params["configId"] == "model":
            model, level = params["value"], "brief"
        elif params["configId"] == "mode":
            mode = params["value"]
        else:
            level = params["value"]
        result = {"configOptions": options()}
    elif method == "session/prompt":
        (root / "permission").write_text(mode)
        with (root / "submissions").open("a") as log:
            print(model, level, file=log)
        text = params["prompt"][0]["text"]
        with (root / "prompts").open("a") as log:
            print(text, file=log)
        if text == "continue":
            reply(rid, result={"stopReason": "end_turn"})
            continue
        if "decline immediately" in text:
            reply(rid, error={"code": -32010, "message": "Unavailable (at 13:55 UTC)",
                "data": {"cognition.ai/errorKind": "unavailable", "cognition.ai/retryable": True}})
            continue
        if primary is None:
            primary = rid
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "work", "update": {"sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "started"}}}}), flush=True)
            if text == "interrupt":
                reply(primary, error={"code": -32010, "message": "Unavailable (at 13:24 UTC)",
                    "data": {"cognition.ai/errorKind": "unavailable", "cognition.ai/retryable": True}})
                primary = None
            continue
        if text == "finish first":
            reply(primary, result={"stopReason": "end_turn"})
            reply(rid, result={"stopReason": "end_turn"})
            primary = None
            continue
        reply(rid, result={"stopReason": "end_turn"})
        reply(primary, error={"code": -32010, "message": "Unavailable (at 13:24 UTC)",
            "data": {"cognition.ai/errorKind": "unavailable", "cognition.ai/retryable": True}})
        continue
    elif method == "session/close":
        result = {}
    else:
        raise AssertionError(method)
    reply(rid, result=result)
