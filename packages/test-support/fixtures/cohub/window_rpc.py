import json
from pathlib import Path
import sys

root = Path(__file__).parent

def emit(record):
    print(json.dumps(record), flush=True)

def records():
    return map(json.loads, sys.stdin)


def cohub(calls):
    staged = []
    for call in calls:
        operation = call["type"]
        if operation == "init":
            native = call["nativeId"]
            seed = call["seed"]
            assert "messages" not in seed and "executions" not in seed
            messages = []
            emit({"type": "event", "event": "snapshot", "snapshot": {
                "nativeId": native, "title": "Paged Cohub session", "turnRunning": False,
                "messages": messages, "executions": {"records": []}}})
            data = {"nativeId": native}
        elif operation == "stage_files":
            files = [Path(path) for path in call["files"]]
            assert [file.read_bytes() for file in files] == [b"window attachment"]
            staged = [{"path": f"/tmp/uploads/window/{file.name}", "size": file.stat().st_size}
                      for file in files]
            data = staged
        elif operation == "send":
            assert staged and call["stagedFiles"] == staged
            assert call["text"] == "continue from the window"
            (root / "accepted-turn").write_text(json.dumps(call))
            messages = [{"id": "cohub-user:new", "role": "user", "completed": True,
                             "turn_usage": {"inputTokens": 7, "outputTokens": 3,
                                            "contextTokens": 41, "contextWindow": 1000},
                             "blocks": [{"kind": "text", "text": call["text"]}, *(
                                 {"kind": "file", "path": file["path"], "bytes": file["size"]}
                                 for file in staged)]}]
            emit({"type": "event", "event": "snapshot", "snapshot": {
                "nativeId": native, "title": "Paged Cohub session", "turnRunning": False,
                "messages": messages, "executions": {"records": []}}})
            data = {"nativeId": native, "turnId": "new", "turnRunning": False}
        elif operation == "shutdown":
            data = {}
        else:
            raise AssertionError(call)
        emit({"type": "response", "id": call["id"], "ok": True, "data": data})
        if operation == "shutdown":
            break


if __name__ == "__main__":
    cohub(records())
