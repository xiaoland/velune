"""Linux integration test appended to the guest probe by cage_activity.rs."""

import shutil
import subprocess
import tempfile
import uuid
from unittest.mock import patch

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    os.environ["HOME"] = tmp
    agent, account, proc = root / "agent", root / "account", root / "proc"
    uid = str(uuid.uuid4())
    for config in (agent, account):
        (config / "projects" / "synthetic").mkdir(parents=True)
        (config / "sessions").mkdir()
    file = agent / "projects" / "synthetic" / f"{uid}.jsonl"
    file.touch()
    os.link(file, account / "projects" / "synthetic" / file.name)

    with subprocess.Popen(["cat"], stdin=subprocess.PIPE) as child:
        process = proc / str(child.pid)
        process.mkdir(parents=True)
        (process / "comm").write_bytes(b"claude\n")
        (process / "environ").write_bytes(b"CLAUDE_CONFIG_DIR=" + os.fsencode(account) + b"\0")
        (process / "stat").write_text(f"{child.pid} (claude) S" + " 0" * 18 + " 111")
        path = account / "sessions" / f"{child.pid}.json"

        def status(value):
            pending = path.with_suffix(".tmp")
            pending.write_text(json.dumps(dict(pid=child.pid, sessionId=uid, status=value, procStart="111")))
            pending.replace(path)

        def stop():
            shutil.rmtree(process)
            child.stdin.close()

        def check(before, after, action):
            # Change only after registration. A timeout-driven rescan must fail.
            wait = ActivityEvents.wait
            triggered = False

            def changed(events, seconds):
                nonlocal triggered
                assert not triggered
                triggered = True
                action()
                assert wait(events, seconds), "no event received"
                return True

            with patch.object(ActivityEvents, "wait", changed):
                result = observe(agent, proc, before, 2)
                assert triggered and result == after, result

        on = [dict(session=uid, busy=True, children=[], notices=[])]
        status("idle")
        check([], on, lambda: status("busy"))
        check(on, [], lambda: status("idle"))
        check([], on, lambda: status("waiting"))
        check(on, [], path.unlink)
        check([], on, lambda: status("busy"))
        if hasattr(os, "pidfd_open"):
            check(on, [], stop)
