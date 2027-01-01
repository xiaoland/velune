import json
import sys
import time
from pathlib import Path

# This fixture serves one request per process.
if "--serve" in sys.argv[1:]:
    sys.exit(0)

request = json.load(sys.stdin)
operation = request["operation"]
account = request.get("runtimeId", "cohub-1")
conversation = f"{account}:space/session"
state = Path(__file__).with_name("cohub-history-actions.json")
actions = json.loads(state.read_text()) if state.is_file() else {}
unobserved_permissions = state.with_name("unobserved-address-permissions").is_file()
unreported_permissions = state.with_name("unreported-address-permissions").is_file()
space_read_failed = state.with_name("unreadable-address-space").is_file()
running = state.with_name("active-history").is_file()
split_spaces = state.with_name("split-address-spaces").is_file()
shared_registration = state.with_name("shared-address-registration").is_file()
title = {"source": "native", "text": actions.get("title", "Address matrix conversation")}
summary = {"id": conversation, "runtimeId": account, "title": title, "initiator": "human"}
message = {
    "id": "cohub-user:address-fixture",
    "role": "user",
    "completed": True,
    "blocks": [{"kind": "text", "text": "Address matrix input"}],
}
if state.with_name("old-address-history").is_file():
    message["turn_settings"] = {
        "runtimeId": f"{account}#claude@rt-old",
        "model": "Matrix model",
    }
if space_read_failed:
    message["turn_settings"] = {"runtimeId": None, "model": "Synthetic history model"}
attachment = state.with_name("synthetic-host-note.txt")
if attachment.is_file():
    message["blocks"][0]["text"] += f" [note](<{attachment}#L12>)"
    message["blocks"].append({"kind": "file", "path": str(attachment), "bytes": attachment.stat().st_size})
if operation == "list":
    listed = [summary]
    if state.with_name("many-history").is_file():
        listed += [dict(summary, id=f"{account}:space/entry-{n}", updatedAtUnixMs=n) for n in range(1, 5)]
    runtime = {"kind": "local", "connected": True, "runtimeId": "rt-9", "harnesses": ["claude"]}
    if state.with_name("removed-address-harness").is_file():
        runtime["harnesses"] = []
    if space_read_failed:
        runtime = {"kind": "unavailable", "reason": "accessDenied"}
    elif unobserved_permissions:
        runtime = None
    elif not unreported_permissions:
        modes = [] if state.with_name("empty-address-permissions").is_file() else ["auto", "read_only", "full_access"]
        runtime["approvalModes"] = {"claude": modes}
    result = {
        "projects": [{
            "id": "space",
            "name": "Test Space",
            "kind": {"kind": "cohubSpace", "runtime": runtime},
        }],
        "assignments": {item["id"]: "space" for item in listed},
        "conversations": listed,
        "cohubAccount": {"id": "account", "spaceIds": ["space", "other"]},
    }
    if split_spaces or shared_registration:
        result["projects"].append({
            "id": "other", "name": "A Other Space",
            "kind": {"kind": "cohubSpace", "runtime": dict(runtime, approvalModes={"claude": ["full_access"]})},
        })
        result["projects"][0]["kind"]["runtime"] = dict(
            runtime, runtimeId="rt-10" if split_spaces else "rt-9",
            approvalModes={"claude": ["read_only"]},
        )
elif operation == "list_active":
    result = {"activeConversationIds": [conversation] if running else []}
elif operation == "summary":
    result = {"summary": summary, "archived": actions.get("archived", False)}
elif operation == "models":
    model = {"id": "matrix-model", "name": "Matrix model", "isDefault": True}
    if unobserved_permissions or unreported_permissions:
        assert request["spaceId"] == "space"
        assert request["harness"] == "claude"
        assert request["runtimeId"] == "rt-9"
        model["reasoningEfforts"] = ["low", "high"]
    if split_spaces or shared_registration:
        space = request["spaceId"]
        with state.with_name("address-model-spaces.log").open("a") as log:
            log.write(space + "\n")
        if split_spaces and space == "space":
            assert request.get("runtimeId") != "rt-9"
        model.update(id=f"{space}-model", name=f"{space} model")
    result = {"spaceRuntimeFailure": "accessDenied"} if space_read_failed and request.get("harness") else {"models": [model]}
elif operation in ("read", "read_page"):
    assert request["nativeId"] == "space/session"
    result = {
        "summary": summary,
        "history": {"nativeId": "space/session", "title": title, "messages": [message]},
    }
    if running:
        result["history"].update(activeTurnStatus="running", activeTurnId="matrix-turn")
elif operation == "rename":
    assert request["nativeId"] == "space/session"
    if request["title"] == "Hold first rename":
        state.with_name("rename-in-flight").touch()
        deadline = time.monotonic() + 5
        while not state.with_name("release-rename").exists() and time.monotonic() < deadline:
            time.sleep(0.01)
    actions["title"] = request["title"]
    state.write_text(json.dumps(actions))
    result = {}
elif operation == "archive":
    assert request["nativeId"] == "space/session"
    actions["archived"] = True
    state.write_text(json.dumps(actions))
    result = {}
else:
    raise AssertionError(f"Unexpected matrix operation {operation}")
print(json.dumps(result))
