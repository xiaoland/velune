import json
from pathlib import Path
import os
import sys
import time
import urllib.request
import uuid

args = sys.argv[1:]
transcript = Path(args[args.index("--resume") + 1]) if "--resume" in args else None
config_dir = Path(os.environ["CLAUDE_CONFIG_DIR"])
trace = config_dir / "fixture.jsonl"
attempts = config_dir / "attempts.jsonl"
attempt = str(uuid.uuid4())
rejection = config_dir / "reject-resume"
mode = rejection.read_text() if rejection.is_file() else None


def emit(event):
    print(json.dumps(event), flush=True)


def append(path, value):
    with path.open("a") as stream:
        stream.write(json.dumps(value) + "\n")


append(attempts, {"event": "launch", "attempt": attempt, "resume": transcript is not None})
if transcript and mode == "exit":
    append(attempts, {"event": "reject_exit", "attempt": attempt})
    sys.exit(1)

previous = []
if transcript:
    previous = [json.loads(line) for line in transcript.read_text().splitlines()]
    assert previous[0]["sessionId"] == transcript.stem
    assert "--no-session-persistence" not in args

first_frame = True
for line in sys.stdin:
    frame = json.loads(line)
    if first_frame:
        append(attempts, {"event": "first_frame", "attempt": attempt, "frame": frame})
        first_frame = False
    if transcript and mode == "initialize":
        assert frame["type"] == "control_request"
        assert frame["request"]["subtype"] == "initialize"
        append(attempts, {"event": "reject_initialize", "attempt": attempt})
        emit({"type": "control_response", "response": {
            "subtype": "error", "request_id": frame["request_id"],
            "error": "synthetic resume rejection",
        }})
        sys.exit(0)
    if frame["type"] == "control_request":
        assert frame["request"]["subtype"] == "initialize"
        if not transcript:
            assert "--model" not in args and "--no-session-persistence" in args
        emit({"type": "control_response", "response": {
            "response": {"models": [{"value": "test-1", "displayName": "Test"}]},
            "subtype": "success", "request_id": frame["request_id"],
        }})
        continue

    text = frame["message"]["content"][0]["text"]
    append(trace, {
        "attempt": attempt, "cwd": os.getcwd(), "input": text,
        "history": [item["message"]["content"][0]["text"] for item in previous
                    if item["type"] in ("user", "assistant")],
    })
    user = {"type": "user", "uuid": str(uuid.uuid4()), "message": frame["message"]}
    previous.append(user)
    if transcript:
        append(transcript, user)
    if text == "terminate before result":
        sys.exit(1)
    if text in ("call fixture tool", "call with correction"):
        config = json.loads(Path(args[args.index("--mcp-config") + 1]).read_text())
        url = config["mcpServers"]["velune"]["url"]
        request = urllib.request.Request(
            url,
            json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": {"name": "fixture_tool", "arguments": {"value": 7}}}).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(request, timeout=10) as response:
            append(config_dir / "tool-results.jsonl", json.load(response)["result"])
    if text == "call with correction":
        correction = json.loads(next(sys.stdin))
        append(config_dir / "corrections.jsonl", correction["message"])
    assistant = {"type": "assistant", "uuid": str(uuid.uuid4()), "message": {
        "role": "assistant", "content": [{"type": "text", "text": "fixture answer"}],
    }}
    emit(assistant)
    emit({"type": "result", "subtype": "success", "usage": {}})
    if transcript:
        time.sleep(0.03)
        append(transcript, assistant)
    previous.append(assistant)
