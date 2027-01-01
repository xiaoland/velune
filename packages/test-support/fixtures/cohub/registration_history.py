import json
import sys

request = json.load(sys.stdin)
operation = request["operation"]
if operation == "list":
    result = {
        "projects": [
            {
                "id": registration,
                "name": "yuan",
                "kind": {
                    "kind": "cohubSpace",
                    "runtime": {
                        "kind": "local",
                        "connected": True,
                        "runtimeId": registration,
                        "harnesses": ["claude"],
                    },
                },
            }
            for registration in ("registration-r1", "registration-r2", "registration-r3")
        ],
        "assignments": {},
        "conversations": [],
    }
elif operation == "list_active":
    result = {"activeConversationIds": []}
elif operation == "models":
    result = {"models": [{"id": "synthetic-model", "name": "Synthetic model", "isDefault": True}]}
else:
    raise AssertionError(f"Unexpected Cohub operation: {operation}")
print(json.dumps(result))
