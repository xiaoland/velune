#!/usr/bin/env python3
import json
from pathlib import Path
import sys


wire = sys.stdin.buffer
request = json.loads(wire.read(int(wire.readline())))
operation = request["operation"]
with Path(__file__).with_name("ssh-operations.jsonl").open("a") as log:
    log.write(json.dumps({"operation": operation, "path": request.get("path")}) + "\n")

if operation == "launch":
    assert request["argv"][:2] == ["/synthetic/node", "/synthetic/helpers/pi_rpc.mjs"]
    assert request["argv"][-2:] == ["--extension", "/synthetic/helpers/pi_virtual_model.mjs"]
    assert request["environment"]["PI_CODING_AGENT_DIR"] == request["environment"]["HOME"] + "/.pi/agent"
    for line in wire:
        query = json.loads(line)
        assert query["type"] == "get_available_models"
        print(json.dumps({"type": "response", "id": query["id"], "success": True,
                          "data": {"models": [{"provider": "synthetic", "id": "example"}]}}), flush=True)
else:
    assert operation in {"mkdir", "write"}
