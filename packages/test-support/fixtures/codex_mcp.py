#!/usr/bin/env python3
import json
import os
import pathlib
import sys
import threading
import time
import uuid

root = pathlib.Path(__file__).resolve().parent
if "--version" in sys.argv:
    print("codex-cli 0.166.0")
    sys.exit(0)


def emit(frame):
    print(json.dumps(frame), flush=True)


def event(method, **fields):
    emit({"method": method, "params": fields})


def request(id, method, **fields):
    emit({"id": id, "method": method, "params": fields})


def terminal(status):
    event("turn/completed", **active, turn={"id": active["turnId"], "status": status})


def question(id, field, secret=False):
    request(
        id, "item/tool/requestUserInput", **active,
        questions=[{"id": field, "question": "Pick a color", "isSecret": secret,
                    "options": [{"label": "Blue"}, {"label": "Red"}]}],
    )


def expire_question():
    deadline = time.monotonic() + 5
    while not (root / "expire").exists():
        if time.monotonic() >= deadline:
            return
        time.sleep(0.02)
    event("serverRequest/resolved", requestId="stop-choice")


def release_caller():
    deadline = time.monotonic() + 15
    while not (root / "release-caller").exists():
        if time.monotonic() >= deadline:
            return
        time.sleep(0.02)
    terminal("completed")


active = None
for line in sys.stdin:
    frame = json.loads(line)
    if "id" not in frame:
        continue
    if "method" not in frame:
        with (root / "answer.jsonl").open("a") as log:
            log.write(json.dumps(frame) + "\n")
        if frame["id"] == "color-choice":
            for id in ("approval", "secret-choice"):
                event("serverRequest/resolved", requestId=id)
            event("item/completed", **active, item={
                "id": active["turnId"] + "-assistant", "type": "agentMessage",
                "text": "Color confirmed: " + frame["result"]["answers"]["color"]["answers"][0]})
            terminal("completed")
        continue
    method, params = frame["method"], frame.get("params", {})
    result = {}
    if method == "config/read":
        result = {"config": {"model_provider": "openai", "model": "synthetic-native"}}
    elif method == "model/list":
        result = {"data": [{"model": "synthetic-native", "supportedReasoningEfforts": [
            {"reasoningEffort": "high"}]}], "nextCursor": None}
    elif method == "thread/start":
        thread = str(uuid.uuid4())
        with (root / "mcp-models.jsonl").open("a") as log:
            log.write(json.dumps(params.get("model")) + "\n")
        server = params.get("config", {}).get("mcp_servers", {}).get("velune")
        if server:
            path = root / ("mcp-" + thread)
            path.write_text(json.dumps({"url": server["url"], "token": os.environ[server["bearer_token_env_var"]]}))
        if "projectId" in params:
            with (root / "project-starts.jsonl").open("a") as log:
                log.write(json.dumps(params) + "\n")
        result = {"thread": {"id": thread, "cwd": params["cwd"] if "projectId" in params else str(root), "name": "Fixture",
                             "modelProvider": "openai", "historyMode": "legacy"}, "model": params.get("model") or "synthetic-native"}
    elif method in ("thread/read", "thread/resume"):
        result = {"thread": {"id": params["threadId"], "cwd": str(root),
                             "modelProvider": "openai", "historyMode": "legacy", "turns": []}}
    elif method in ("thread/list", "project/list"):
        result = {"data": [], "nextCursor": None}
    elif method == "turn/start":
        if "first dispatch rejected" in str(params["input"]):
            emit({"id": frame["id"], "error": {"code": -32602, "message": "fixture rejected first dispatch"}})
            continue
        turn = str(uuid.uuid4())
        active = {"threadId": params["threadId"], "turnId": turn}
        emit({"id": frame["id"], "result": {"turn": {"id": turn}}})
        event("turn/started", **active, turn={"id": turn})
        event("item/completed", **active, item={
            "id": turn + "-user", "type": "userMessage", "content": params["input"]})
        text = str(params["input"])
        with (root / "mcp-turns.jsonl").open("a") as log:
            log.write(json.dumps({"thread": active["threadId"], "text": text, "model": params.get("model"), "effort": params.get("effort"), "permission": params.get("approvalPolicy")}) + "\n")
        if params["input"][0].get("text") == "await caller release":
            threading.Thread(target=release_caller, daemon=True).start()
        elif "await input" in text:
            question("color-choice", "color")
            question("secret-choice", "secret-value", secret=True)
            request("approval", "item/commandExecution/requestApproval", **active, command="fixture")
        elif "await stop" in text:
            question("stop-choice", "color")
            threading.Thread(target=expire_question, daemon=True).start()
        else:
            terminal("completed")
        continue
    elif method == "turn/steer":
        (root / "steer-called").touch()
        with (root / "steers.jsonl").open("a") as log:
            log.write(json.dumps(params) + "\n")
    elif method == "turn/interrupt":
        with (root / "stop.jsonl").open("a") as log:
            log.write(json.dumps(params) + "\n")
        assert params["turnId"] == active["turnId"]
        terminal("interrupted")
    emit({"id": frame["id"], "result": result})
