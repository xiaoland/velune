import json
from pathlib import Path
import sys
import time

root = Path(__file__).parent
request = json.load(sys.stdin)
operation = request["operation"]
runtime = request.get("runtimeId", "window-cohub")
native = request.get("nativeId", "space/long")
summary = {
    "id": f"{runtime}:{native}",
    "runtimeId": runtime,
    "initiator": "human",
    "title": {"source": "native", "text": "Paged Cohub session"},
}
title = summary["title"]
with (root / "history-calls").open("a") as log:
    log.write(f"{operation} {native}\n")

def message(number):
    return {"id": f"cohub-user:{number}", "role": "user", "completed": True,
            "blocks": [{"kind": "text", "text": f"User turn {number}"}],
            "turn_usage": {"inputTokens": 100, "outputTokens": 6,
                           "contextTokens": 40, "contextWindow": 1000}}

if operation == "list":
    result = {"projects": [], "assignments": {}, "conversations": [summary]}
elif operation == "list_active":
    result = {"activeConversationIds": []}
elif operation == "summary":
    result = {"summary": summary}
elif operation == "models":
    if (root / "block-models").exists():
        (root / "models-started").touch()
        deadline = time.monotonic() + 10
        while not (root / "release-models").exists() and time.monotonic() < deadline:
            time.sleep(.01)
        assert (root / "release-models").exists(), "owner did not progress"
    if (root / "fail-models").exists():
        raise RuntimeError("synthetic model catalog failure")
    result = {"models": [{"id": "synthetic-model",
                         "name": "Synthetic 2" if (root / "newer-models").exists() else "Synthetic",
                         "reasoningEfforts": ["medium", "high"], "isDefault": True}]}
    if (root / "empty-models").exists():
        result = {"models": []}
elif operation == "read_page":
    if ((root / "block-head").exists() and request["forSubmission"]
            or (root / "block-window").exists() and request.get("before") is None):
        (root / "head-started").touch()
        deadline = time.monotonic() + 10
        while not (root / "release-head").exists() and time.monotonic() < deadline:
            time.sleep(.01)
        assert (root / "release-head").exists(), "owner did not progress"
    end = int(request.get("before") or (0 if native == "space/empty" else 400))
    older = str(end - 4) if end > 4 else None
    latest = {"runtimeId": runtime, "model": None, "effort": "high", "permissionMode": None}
    result = {
        "summary": summary,
        "history": {"nativeId": native, "title": title,
                    "messages": [message(i) for i in range(max(1, end - 3), end + 1)]},
        "olderCursor": older,
        "turnSettingsHead": {"latestRuntimeId": runtime, "runtimes": {
            runtime: {"latest": latest, "latestModel": {**latest, "model": "synthetic-model"}}
        }},
    }
else:
    raise AssertionError(f"unexpected history operation: {request}")

print(json.dumps(result))
