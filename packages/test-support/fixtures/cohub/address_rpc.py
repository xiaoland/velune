import json
import os
import sys
from pathlib import Path


def emit(value):
    print(json.dumps(value), flush=True)


log = Path(__file__).with_name("address-prompts.jsonl")
observations = log.with_name("address-observations.log")
native_id = None
observing = False
for line in sys.stdin:
    call = json.loads(line)
    operation = call["type"]
    if operation == "init":
        assert call.get("spaceId") in (None, "space")
        native_id = call.get("nativeId") or "space/session"
        observing = observations.with_name("active-history").exists() and call.get("nativeId") is not None
        data = {"nativeId": native_id}
        if observing:
            with observations.open("a") as output:
                output.write(f"{os.getpid()}\n")
        emit({"type": "event", "event": "snapshot", "snapshot": {
            "nativeId": native_id, "title": "Address matrix conversation", "turnRunning": observing,
            "activeTurnStatus": "running" if observing else None,
            "messages": [], "executions": {"records": []},
        }})
    elif operation == "send":
        assert native_id == "space/session"
        assert call["text"] == "Synthetic address prompt"
        with log.open("a") as output:
            output.write(json.dumps({"harness": call.get("harness"), "approvalMode": call.get("approvalMode"), "space": native_id.split("/")[0], "model": call.get("model"), "source": call.get("source")}) + "\n")
        if call.get("model") == "other-model":
            emit({
                "type": "response", "id": call["id"], "ok": False, "code": "prompt_not_sent",
                "error": "Synthetic native model refusal",
            })
            continue
        data = {"turnId": "matrix-turn"}
        if log.with_name("settled-address-prompts").is_file():
            data["turnRunning"] = False
    elif operation == "shutdown":
        data = {"ok": True}
    else:
        raise AssertionError(operation)
    emit({"type": "response", "id": call["id"], "ok": True, "data": data})
    if operation == "shutdown":
        break
