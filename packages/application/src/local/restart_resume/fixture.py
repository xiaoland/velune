#!/usr/bin/env python3
import datetime
import fcntl
import json
import os
import pathlib
import sys
import threading
import time
import uuid

root = pathlib.Path(__file__).resolve().parent
kind = pathlib.Path(sys.argv[0]).name


stdout = threading.Lock()


def emit(record):
    with stdout:
        print(json.dumps(record), flush=True)


def lines(path):
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def append(path, record):
    with path.open("a") as stream:
        stream.write(json.dumps(record) + "\n")


def records():
    for line in sys.stdin:
        yield json.loads(line)


def setting(name, default=""):
    path = root / name
    return path.read_text() if path.exists() else default


def wait_for(name):
    until = time.monotonic() + 8
    while not (root / name).exists():
        if time.monotonic() >= until:
            raise RuntimeError("test did not release " + name)
        time.sleep(.005)


def codex(frames=None, recovery=None):
    locks = []
    active = None
    home = pathlib.Path(os.environ["CODEX_HOME"])

    def ack(frame, result):
        emit({"id": frame["id"], "result": result})

    def notify(method, **params):
        emit({"method": method, "params": params})

    def thread(native, include_turns=False):
        history = lines(root / (native + "-turns"))
        result = {"id": native, "name": "Synthetic Codex", "cwd": str(root), "historyMode": "legacy",
                  "modelProvider": "openai"}
        if include_turns:
            result["turns"] = history
        return result

    def writer(native):
        directory = home / "thread-writer-locks"
        directory.mkdir(parents=True, exist_ok=True)
        lock = (directory / (native + ".lock")).open("a")
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        locks.append(lock)

    def finish(native, status):
        path = root / (native + "-turns")
        history = lines(path)
        history[-1]["status"] = status
        path.write_text("".join(json.dumps(row) + "\n" for row in history))
        notify("turn/completed", threadId=native, turn=history[-1])

    for frame in records() if frames is None else frames:
        if "id" not in frame:
            continue
        method, params = frame["method"], frame.get("params", {})
        native = params.get("threadId")
        result = {}
        if method == "config/read":
            result = {"config": {"model_provider": "openai", "model": "fixture-model"}}
        elif method == "thread/start":
            index = len(list(root.glob("*-created"))) + 1
            active = f"00000000-0000-4000-8000-{index:012d}"
            (root / (active + "-created")).touch()
            writer(active)
            result = {"thread": thread(active), "model": "fixture-model"}
        elif method == "thread/resume":
            active = native
            try:
                writer(native)
            except BlockingIOError:
                emit({"id": frame["id"], "error": {
                    "code": -32600, "message": f"thread {native} already has an active writer",
                }})
                continue
            append(root / "codex-wire", {"kind": "writer", "id": native})
            if setting("mutate-after-writer") == native:
                path = root / (native + "-turns")
                path.write_text(path.read_text().replace("original turn", "modified turn"))
            result = {"thread": thread(active), "model": "fixture-model"}
        elif method == "thread/read":
            if setting("block-codex-read") == native:
                try:
                    (root / "codex-read-entered").touch(exist_ok=False)
                except FileExistsError:
                    pass
                else:
                    wait_for("codex-read-release")
            result = {"thread": thread(native, params.get("includeTurns"))}
        elif method == "thread/backgroundTerminals/list":
            result = {"data": []}
        elif method == "turn/start":
            path = root / (active + "-turns")
            index = len(lines(path)) + 1
            inputs = params.get("input", [])
            text = "".join(item["text"] for item in inputs if item["type"] == "text")
            append(root / "codex-wire", {"kind": "turn", "id": active, "text": text,
                                        "effort": params.get("effort"), "model": params.get("model")})
            outcome = recovery(text, active) if recovery else None
            if outcome == "reject":
                emit({"id": frame["id"], "error": {"code": -32602, "message": "recovery rejected"}})
                continue
            item = {"id": f"prompt-{index}", "type": "userMessage", "content": inputs}
            turn = {"id": f"turn-{index}", "status": "inProgress", "items": [item] if inputs else []}
            append(path, turn)
            if text and setting("block-codex-turn") == text:
                (root / "codex-turn-entered").touch()
                wait_for("codex-turn-release")
            ack(frame, {"turn": turn})
            notify("turn/started", threadId=active, turn=turn)
            if inputs:
                notify("item/completed", threadId=active, turnId=turn["id"], item=item)
            if outcome:
                finish(active, outcome)
            elif text.startswith("queue "):
                finish(active, "completed")
            elif not text and (root / "codex-recovery-outcome").exists():
                wait_for("codex-recovery-release")
                finish(active, setting("codex-recovery-outcome"))
            continue
        elif method == "turn/interrupt":
            append(root / "codex-wire", {"kind": "interrupt", "id": native})
            ack(frame, {})
            mode = setting("cancel-" + native)
            if mode == "approval":
                emit({"id": "late-approval", "method": "item/commandExecution/requestApproval",
                      "params": {"threadId": native, "turnId": params["turnId"], "itemId": "cmd",
                                 "command": "echo test", "cwd": str(root)}})
            finish(native, "completed" if mode == "natural" else "interrupted")
            continue
        ack(frame, result)


def claude(frames, recovery=None):
    session, prompt, path = None, None, None

    def finish(cancelled=False):
        send = {"type": "result", "subtype": "success", "is_error": False,
                "session_id": session, "user_message_uuid": prompt["uuid"]}
        if cancelled:
            send["terminal_reason"] = "aborted_streaming"
            entry = {"type": "user", "uuid": str(uuid.uuid4()), "parentUuid": prompt["uuid"],
                     "promptId": prompt["promptId"], "sessionId": session, "cwd": str(root),
                     "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}}
        else:
            entry = {"type": "assistant", "uuid": str(uuid.uuid4()), "parentUuid": prompt["uuid"],
                     "sessionId": session, "cwd": str(root),
                     "message": {"role": "assistant", "id": "response", "model": "fixture-model",
                                 "stop_reason": "end_turn", "content": [{"type": "text", "text": "Synthetic answer"}]}}
            emit(dict(entry, session_id=session))
        append(path, entry)
        emit(send)
        emit({"type": "system", "subtype": "session_state_changed", "state": "idle"})

    for frame in frames:
        if frame["type"] == "control_request":
            subtype = frame["request"]["subtype"]
            emit({"type": "control_response", "response": {
                "subtype": "success", "request_id": frame["request_id"],
                "response": {"models": [], "mcpServers": [], "errors": {}},
            }})
            if subtype == "interrupt":
                append(root / "claude-wire", {"kind": "interrupt", "id": session})
                finish(cancelled=True)
        elif frame["type"] == "user":
            session = frame["session_id"]
            project = pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"]) / "projects" / "synthetic"
            project.mkdir(parents=True, exist_ok=True)
            path = project / (session + ".jsonl")
            earlier = lines(path)
            prompt = {"type": "user", "uuid": frame["uuid"], "parentUuid": earlier[-1]["uuid"] if earlier else None,
                      "promptId": frame["uuid"], "promptSource": "sdk", "turnPosition": "start",
                      "sessionId": session, "cwd": str(root),
                      "timestamp": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                      "message": frame["message"]}
            append(path, prompt)
            text = "".join(item["text"] for item in frame["message"]["content"])
            append(root / "claude-wire", {"kind": "turn", "id": session, "text": text})
            outcome = recovery(text, session) if recovery else None
            emit({"type": "command_lifecycle", "state": "started",
                  "command_uuid": "another-input" if outcome == "foreign" else frame["uuid"],
                  "session_id": session})
            if text.startswith("queue ") or not text:
                finish()


def pi_messages(path):
    return [entry["message"] for entry in lines(path) if entry["type"] == "message"]


def pi_history():
    path = pathlib.Path(sys.argv[sys.argv.index("--inspect-session") + 1])
    data = {"cwd": str(root), "messages": pi_messages(path),
            "summary": {"path": str(path), "cwd": str(root), "name": "Synthetic Pi"}}
    emit(data)


def pi_path():
    return pathlib.Path(sys.argv[sys.argv.index("--session") + 1]) if "--session" in sys.argv else root / "pi-session.jsonl"


def pi_append(path, message):
    if not path.exists():
        append(path, {"type": "session", "id": "00000000-0000-4000-8000-000000000001",
                      "version": 3, "timestamp": "2026-12-07T00:00:00Z", "cwd": str(root)})
    if "id" not in message:
        message["id"] = f"pi-message-{len(lines(path))}"
    append(path, {"type": "message", "message": message})


def pi_rpc(frames, recovery=None):
    if "--validate" in sys.argv:
        return
    path = pi_path()
    (root / "pi-pid").write_text(str(os.getpid()))

    def response(frame, data=None):
        emit({"type": "response", "id": frame["id"], "command": frame["type"],
              "success": True, "data": data or {}})

    def add_message(role, text, **extras):
        message = {"role": role, "content": text, **extras}
        pi_append(path, message)
        emit({"type": "message_start", "message": message})
        emit({"type": "message_end", "message": message})

    for frame in frames:
        command = frame["type"]
        if command == "get_state":
            response(frame, {"sessionFile": str(path), "sessionName": "Synthetic Pi"})
        elif command == "get_messages":
            response(frame, {"messages": pi_messages(path)})
        elif command == "prompt":
            text = frame["message"]
            if text.startswith("/velune-projection-sync "):
                messages = pi_messages(path)
                data = {"requestId": frame["id"], "snapshotVersion": 1, "messages": messages,
                        "messageIds": [message["id"] for message in messages], "identityConfirmations": [],
                        "sessionFile": str(path), "name": "Synthetic Pi", "cwd": str(root)}
                emit({"type": "extension_ui_request", "method": "setStatus",
                      "statusKey": "velune.session-metadata", "statusText": json.dumps(data)})
                response(frame, {"disposition": "handled"})
            elif text.startswith("/velune-background-work "):
                emit({"type": "extension_ui_request", "method": "setStatus", "statusKey": "velune.background-work-v1",
                      "statusText": json.dumps({"version": 1, "kind": "unsupported", "supported": False, "tasks": []})})
                response(frame, {"disposition": "handled"})
            else:
                append(root / "pi-wire", {"kind": "turn", "text": text})
                if recovery:
                    recovery(text, str(path))
                response(frame, {"disposition": "started"})
                emit({"type": "agent_start"})
                add_message("user", text)
                if text.startswith("queue ") or text == "continue":
                    add_message("assistant", "Synthetic answer", stopReason="stop")
                    emit({"type": "agent_settled"})
        elif command == "abort":
            append(root / "pi-wire", {"kind": "interrupt"})
            response(frame)
            add_message("assistant", "Synthetic abort", stopReason="aborted")
            emit({"type": "agent_settled", "aborted": True})
        else:
            response(frame)


if __name__ == "__main__":
    if "--version" in sys.argv:
        print({"claude": "2.1.286 (Claude Code)", "codex": "codex-cli 0.166.0", "pi": "1.4.0"}[kind])
    elif kind == "codex":
        codex()
    elif kind == "claude":
        claude(records())
    elif kind == "pi_sessions.mjs":
        pi_history()
    elif kind == "pi_rpc.mjs":
        pi_rpc(records())
