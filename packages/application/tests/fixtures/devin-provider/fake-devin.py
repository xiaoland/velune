#!/usr/bin/env python3
"""ACP fixture for the subscriber-facing Devin CLI, without any live account."""
import json
import os
from pathlib import Path
import sys

root = Path(__file__).parent
assert sys.argv[1:] == ["acp", "--process-model", "in-process"]
assert not {"DEVIN_MODEL", "DEVIN_PERMISSION_MODE", "DEVIN_REFUSAL_FALLBACK"} & os.environ.keys()
profile = Path(os.environ["XDG_CONFIG_HOME"]) / "devin"
login = Path(os.environ["XDG_DATA_HOME"]) / "devin/credentials.toml"
assert login.samefile(root / "data/devin/credentials.toml")
assert not (login.parent / "daily-session").exists()
assert json.loads((profile / "config.json").read_text())["subagents_enabled"] is False
notes = (profile / "AGENTS.md").read_text()
with (root / "launches").open("a") as output:
    print(Path.home(), file=output)

models = {
    "id": "model",
    "category": "model",
    "type": "select",
    "currentValue": "account-choice",
    "options": [
        {"value": "account-choice", "name": "Account Default"},
        {"value": "explicit-variant", "name": "Chosen Variant"},
    ],
}
thought = {"id":"thought_level", "type":"select", "currentValue":"medium",
           "options":[{"value":"medium"},{"value":"high"}]}
session = "devin-acp-fixture"


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


for line in sys.stdin:
    message = json.loads(line)
    name = message["method"]
    params = message.get("params", {})
    if name == "initialize":
        result = {
            "protocolVersion": 1,
            "agentCapabilities": {"sessionCapabilities": {"close": {}}},
        }
    elif name == "session/new":
        assert "_meta" not in params
        assert Path(params["cwd"]).samefile(Path.cwd())
        assert params["mcpServers"] == []
        initial = {**thought, "options": [{"value": "medium"}]}
        result = {"sessionId": session, "configOptions": [models, initial]}
    elif name == "session/close":
        result = {}
    elif name == "session/set_config_option" and params["configId"] == "thought_level":
        assert models["currentValue"] == "explicit-variant"
        assert params["value"] == "high"
        thought["currentValue"] = params["value"]
        result = {"configOptions": [models, thought]}
    elif name == "session/set_config_option":
        assert params == {
            "sessionId": session,
            "configId": "model",
            "value": "explicit-variant",
        }
        models["currentValue"] = params["value"]
        result = {"configOptions": [models, thought]}
    elif name == "session/prompt":
        assert models["currentValue"] == "explicit-variant"
        assert thought["currentValue"] == "high"
        assert "synthetic instructions" in notes
        if params["prompt"] == [{"type": "text", "text": "invalid-input"}]:
            send(id=message["id"], error={"code": -32602, "message": "Fixture request has an invalid tool schema"})
            continue
        if params["prompt"] == [{"type": "text", "text": "weekly-quota"}]:
            send(id=message["id"], error={"code": -32011, "message": "Your weekly usage quota has been exhausted"})
            continue
        if params["prompt"] == [{"type": "text", "text": "quota"}]:
            send(id=message["id"], error={
                "code": -32010,
                "message": "Unavailable (at 00:12:34 UTC)",
                "data": {"cognition.ai/errorKind": "unavailable", "cognition.ai/retryable": True},
            })
            continue
        assert params["prompt"] == [{"type": "text", "text": "hello"}]
        send(method="session/update", params={
            "sessionId": session,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "Devin synthetic reply"},
            },
        })
        result = {"stopReason": "end_turn"}
    else:
        raise AssertionError(name)
    send(id=message["id"], result=result)
