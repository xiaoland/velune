import json
from pathlib import Path
import sys

request = json.load(sys.stdin)
runtime = request.get("runtimeId", "synthetic-cohub-mark-read")
native = "space/tool-only"
text_native = "space/text-reply"
lagging_native = "space/lagging-directory"
offlist_native = "space/off-list"
failed_native = "space/write-failure"
activity = 1767312000000
next_activity = activity + 86400000
root = Path(__file__).resolve().parent
def version(message_id, sequence, legacy=activity):
    return {"messageId": message_id, "sequence": sequence, "legacyUnixMs": legacy}


summary = {
    "id": f"{runtime}:{native}", "runtimeId": runtime, "initiator": "human",
    "title": {"source": "native", "text": "Synthetic Cohub tool-only turn"},
    "updatedAtUnixMs": activity,
    "contentVersion": version("cohub-user:turn", 1),
}
operation = request["operation"]
text_summary = {**summary, "id": f"{runtime}:{text_native}",
                "title": {"source": "native", "text": "Synthetic Cohub text reply"},
                "contentVersion": version("cohub-assistant:turn", 2)}
history_activity = next_activity if (root / "foreground-next").exists() else activity
lagging_summary = {**text_summary, "id": f"{runtime}:{lagging_native}", "updatedAtUnixMs": history_activity,
                   "contentVersion": version("cohub-assistant:next", 6, next_activity)
                   if history_activity == next_activity else text_summary["contentVersion"]}
offlist_summary = {**text_summary, "id": f"{runtime}:{offlist_native}"}
failed_summary = {**text_summary, "id": f"{runtime}:{failed_native}"}
summaries = {native: summary, text_native: text_summary, lagging_native: lagging_summary,
             offlist_native: offlist_summary, failed_native: failed_summary}
if operation == "list":
    listed_activity = history_activity if (root / "directory-caught-up").exists() else activity - 86400000
    result = {"projects": [], "assignments": {}, "conversations": [summary, text_summary, failed_summary,
                  {**lagging_summary, "updatedAtUnixMs": listed_activity,
                   "contentVersion": lagging_summary["contentVersion"] if (root / "directory-caught-up").exists()
                   else version("cohub-user:turn", 1, listed_activity)}]}
elif operation == "list_active":
    result = {"activeConversationIds": []}
elif operation == "models":
    result = {"models": [{"id": "synthetic-model", "name": "Synthetic", "isDefault": True}]}
elif operation == "summary":
    result = {"summary": summaries[request["nativeId"]], "archived": False}
elif operation in ("read", "read_page"):
    requested = request["nativeId"]
    selected = summaries[requested]
    messages = [
        {"id": "cohub-user:turn", "role": "user", "completed": True,
         "blocks": [{"kind": "text", "text": "Use a tool"}]},
        {"id": "cohub-msg:turn:tool", "role": "assistant", "completed": True,
         "timestamp_unix_ms": selected["updatedAtUnixMs"],
         "blocks": [{"kind": "tool", "title": "Synthetic tool", "state": "completed"}]},
    ]
    if requested != native:
        messages[-1] = {**messages[-1], "id": "cohub-assistant:turn", "timestamp_unix_ms": activity,
                        "blocks": [{"kind": "text", "text": "Synthetic reply"}]}
        if selected["updatedAtUnixMs"] == next_activity:
            messages.append({**messages[-1], "id": "cohub-assistant:next", "timestamp_unix_ms": next_activity,
                             "blocks": [{"kind": "text", "text": "Synthetic follow-up"}]})
    executions = {"records": [{
        "id": "cohub-turn:turn", "kind": "UserTurn", "outcome": "completed",
        "message_ids": [message["id"] for message in messages],
    }]}
    result = {"summary": selected, "history": {"nativeId": requested, "title": selected["title"],
              "messages": messages, "executions": executions}}
else:
    raise AssertionError(f"Unexpected Cohub operation: {operation}")

print(json.dumps(result))
