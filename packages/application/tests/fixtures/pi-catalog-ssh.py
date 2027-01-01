#!/usr/bin/env python3
import json
from pathlib import Path
import sys
import time


wire = sys.stdin.buffer
root = Path(__file__).resolve().parent
wire.read(BOOTSTRAP_BYTES)
request = json.loads(wire.read(int(wire.readline())))
operation = request["operation"]
if operation == "prepare_executables" and "health" in request:
    entries = request["health"]["entries"]
    assert entries["binary"]["path"] in {"/synthetic/pi", "/synthetic/new-pi"}
    assert entries["node"]["path"] == "/synthetic/node"
    print(json.dumps({"files": {}, "missing": {"binary": "missing"}}), flush=True)
    sys.exit(0)

with Path(__file__).with_name("ssh-operations.jsonl").open("a") as log:
    log.write(json.dumps({"operation": operation, "path": request.get("path")}) + "\n")

if operation == "launch":
    assert request["argv"][:2] == ["/synthetic/node", "/synthetic/helpers/pi_rpc.mjs"]
    assert request["argv"][-2:] == ["--extension", "/synthetic/helpers/pi_virtual_model.mjs"]
    assert request["environment"]["PI_CODING_AGENT_DIR"] == request["environment"]["HOME"] + "/.pi/agent"
    for line in wire:
        query = json.loads(line)
        if query["type"] == "get_state":
            print(json.dumps({"type": "response", "id": query["id"], "success": True,
                              "data": {"model": {"provider": "synthetic", "id": "example"}}}), flush=True)
            continue
        assert query["type"] == "get_available_models"
        if (root / "hold-catalog").is_file():
            with (root / "catalog-readers").open("a") as readers:
                readers.write("started\n")
            (root / "catalog-entered").touch()
            deadline = time.monotonic() + 8
            while not (root / "release-catalog").exists():
                assert time.monotonic() < deadline
                time.sleep(0.01)
        print(json.dumps({"type": "response", "id": query["id"], "success": True,
                          "data": {"models": [{"provider": "synthetic", "id": "example"}]}}), flush=True)
elif operation == "write_resources":
    files = request["files"]
    assert {"/synthetic/helpers/pi_rpc.mjs", "/synthetic/helpers/pi_virtual_model.mjs"} <= {
        file["path"] for file in files
    }
    assert all(bytes.fromhex(file["content"]) == b"" for file in files)
else:
    assert operation in {"mkdir", "write"}
