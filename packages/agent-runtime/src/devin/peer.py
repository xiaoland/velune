#!/usr/bin/python3 -S
import json
import os
import sys
from pathlib import Path

assert sys.argv[1:] == ["acp"]
home = Path(__file__).parent
assert Path.home() == home
for variable, relative in [("CONFIG", ".config"), ("DATA", ".local/share"),
                           ("CACHE", ".cache"), ("STATE", ".local/state")]:
    assert Path(os.environ[f"XDG_{variable}_HOME"]) == home / relative
model, level = "first", "brief"


def option(key, current, choices):
    return dict(type="select", id=key, name=key, currentValue=current,
                options=[dict(name=value, value=value) for value in choices])


def options():
    return [
        option("mode", "ask", ["ask", "edit"]),
        option("model", model, ["first", "opaque-medium"]),
        option("thought_level", level, ["brief", "full" if model == "first" else "extra"]),
    ]


for line in sys.stdin:
    request = json.loads(line)
    with Path(__file__).with_name("wire").open("a") as log:
        log.write(line)
    method = request["method"]
    if method == "initialize":
        result = dict(protocolVersion=1, agentCapabilities={
            "loadSession": True, "sessionCapabilities": {"close": {}, "list": {}},
            "_meta": {"cognition.ai/persistOnCreate": True}})
    elif method == "session/list":
        result = dict(sessions=[
            dict(sessionId="a", cwd=str(home), _meta={"cognition.ai/isPinned": True}),
            dict(sessionId="b", cwd=str(home), _meta={"cognition.ai/isPinned": "false"}),
            dict(sessionId="c", cwd=str(home))])
    elif method == "session/new":
        result = dict(sessionId="s", configOptions=options())
    elif method == "session/load":
        model, level = "opaque-medium", "extra"
        result = dict(configOptions=options())
    elif method == "session/set_config_option":
        params = request["params"]
        if params["configId"] == "model":
            model, level = params["value"], "brief"
        else:
            assert params["configId"] == "thought_level"
            level = params["value"]
        result = dict(configOptions=options())
    elif method == "session/prompt":
        result = dict(stopReason="end_turn")
    elif method == "session/close":
        result = {}
    else:
        raise AssertionError(method)
    print(json.dumps(dict(jsonrpc="2.0", id=request["id"], result=result)), flush=True)
