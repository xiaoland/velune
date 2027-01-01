import json, os, tempfile
from pathlib import Path

# The probe reports raw facts only; agent-runtime decides running or ended.
root = Path(tempfile.mkdtemp())
session = "64bf9165-4d47-4c22-bde6-a20b694a19de"
config = root / "config"
project = config / "projects" / "-synthetic"
agents = project / session / "subagents"
agents.mkdir(parents=True)
(config / "sessions").mkdir()
notice = (
    '{"type":"user","origin":{"kind":"task-notification"},"timestamp":"2026-12-24T08:56:25.676Z",'
    '"message":{"role":"user","content":"<task-notification><task-id>aaborted</task-id>'
    '<status>failed</status></task-notification>"}}'
)
(project / f"{session}.jsonl").write_text('{"type":"summary"}\n' + notice + "\n")
for name, meta in (("arunning", {"description": "x"}), ("adone", {"finished": True}), ("aaborted", {})):
    (agents / f"agent-{name}.jsonl").write_text("{}\n")
    (agents / f"agent-{name}.meta.json").write_text(json.dumps(meta))
proc = root / "proc" / "77"
proc.mkdir(parents=True)
(proc / "comm").write_bytes(b"claude\n")
(proc / "environ").write_bytes(b"CLAUDE_CONFIG_DIR=" + os.fsencode(config) + b"\0")
(proc / "stat").write_text("77 (claude) S" + " 0" * 18 + " 100")

def record(status):
    (config / "sessions" / "77.json").write_text(
        json.dumps({"pid": 77, "sessionId": session, "status": status, "procStart": "100"}))

record("idle")
found = running_sessions(config, root / "proc")
assert len(found) == 1 and found[0]["session"] == session and found[0]["busy"] is False, found
children = {c["agent"]: c for c in found[0]["children"]}
assert set(children) == {"arunning", "adone", "aaborted"}, children
assert [c["finished"] for c in (children["arunning"], children["adone"], children["aaborted"])] == [False, True, False]
assert all(isinstance(c["metaMs"], int) and isinstance(c["transcriptMs"], int) for c in children.values())
# Only the notification's task-id, status and time are reported.
assert found[0]["notices"] == [{"agent": "aaborted", "status": "failed", "atMs": 1798102585676}], found[0]["notices"]
# A stopped agent leaves only the interruption marker, followed by bookkeeping.
assert not any(c["interrupted"] for c in children.values()), children
stopped = ('{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}\n'
           '{"type":"data-flow-records"}\n')
(agents / "agent-arunning.jsonl").write_text(stopped)
interrupted = lambda: {c["agent"]: c["interrupted"] for c in running_sessions(config, root / "proc")[0]["children"]}
assert interrupted()["arunning"] is True
(agents / "agent-arunning.jsonl").write_text(stopped + '{"type":"user","message":{"role":"user","content":"continue"}}\n')
assert interrupted()["arunning"] is False
record("busy")
assert running_sessions(config, root / "proc")[0]["busy"] is True
# A session with no sub-agents and no busy turn is not reported at all.
for entry in agents.iterdir():
    entry.unlink()
record("idle")
assert running_sessions(config, root / "proc") == []
