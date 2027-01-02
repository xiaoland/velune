#!/usr/bin/env python3
import json
from pathlib import Path
import subprocess
import sys
import time

root = Path(__file__).resolve().parent
wire = sys.stdin.buffer
bootstrap = wire.read(BOOTSTRAP_BYTES)
request = json.loads(wire.read(int(wire.readline())))
argv = request.get("argv", [])
if request["operation"] == "launch" and argv[:2] == ["python3", "-c"] and '"claude_history.py"' in argv[2]:
    with (root / "history-attempts").open("a") as log:
        log.write("read\n")
    if (root / "history-offline").exists():
        sys.exit("synthetic history source offline")
    if (root / "history-timeout").exists():
        time.sleep(20)
        sys.exit("synthetic history source did not respond")
    # Count actual full materializations, including those requested by list summaries.
    argv[2] = f"""
import sys
def count_history(frame, event, _):
    if event == 'call' and frame.f_code.co_name == 'history' and frame.f_code.co_filename == 'claude_history.py':
        with open({str(root / "full-reads")!r}, 'a') as log:
            log.write('read\\n')
sys.setprofile(count_history)
""" + argv[2]
payload = json.dumps(request).encode()
sys.exit(subprocess.run(
    ["/bin/sh", "-c", sys.argv[-1]],
    input=bootstrap + str(len(payload)).encode() + b"\n" + payload + wire.read(),
).returncode)
