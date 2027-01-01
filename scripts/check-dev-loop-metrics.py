#!/usr/bin/env python3

import importlib.util
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("dev_loop_metrics", Path(__file__).with_name("dev-loop-metrics.py"))
metrics = importlib.util.module_from_spec(spec)
spec.loader.exec_module(metrics)

T0 = 1796700000


def stamp(offset):
    import datetime as dt
    return dt.datetime.fromtimestamp(T0 + offset, dt.timezone.utc).isoformat().replace("+00:00", "Z")


def write_jsonl(path, items):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(item) + "\n" for item in items))


class DevLoopMetricsTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def codex_rollout(self):
        call = lambda offset, cid, body, name="exec": {"timestamp": stamp(offset), "type": "response_item", "payload": {"type": "custom_tool_call", "call_id": cid, "name": name, "input": body}}
        out = lambda offset, cid, text="": {"timestamp": stamp(offset), "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": cid, "output": text}}
        usage = lambda offset, size: {"timestamp": stamp(offset), "type": "token_usage_record", "payload": {"usage": {"input_tokens": size, "output_tokens": 10}}}
        return [
            {"timestamp": stamp(0), "type": "session_meta", "payload": {"id": "worker-1", "cwd": "/w/.worktrees/velune/task"}},
            {"timestamp": stamp(0), "type": "event_msg", "payload": {"type": "task_started"}},
            {"timestamp": stamp(1), "type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "UserMessage", "content": [{"type": "text", "text": "抖动还是一样"}]}}},
            usage(5, 1000), call(5, "a", "text(await tools.exec_command({cmd:`rg foo src`}))"), out(6, "a"),
            usage(16, 2000), call(16, "b", "await tools.exec_command({cmd:`svc run build-macos`, yield_time_ms:1000})"),
            out(17, "b", '{"session_id":42}'),
            usage(27, 3000), call(27, "c", "await tools.write_stdin({session_id:42})"), out(87, "c"),
            usage(97, 3000), call(97, "d", "text(await tools.apply_patch(`*** Begin Patch`))"), out(98, "d"),
            {"timestamp": stamp(120), "type": "event_msg", "payload": {"type": "task_complete"}},
        ]

    def test_codex_turn_steps_and_role(self):
        path = self.root / "codex/2026/12/08/rollout.jsonl"
        write_jsonl(path, self.codex_rollout())
        match = lambda cwd: "velune" in cwd
        [request] = metrics.read_codex(str(path), match, {"worker-1"}, T0 - 10, T0 + 1000)
        self.assertEqual(request.role, "worker")
        self.assertEqual(request.end - request.start, 120)
        self.assertEqual(request.model_calls, 4)
        self.assertEqual(dict(request.step_count), {"read": 1, "build": 1, "poll": 1, "edit": 1})
        self.assertEqual(request.tool_seconds["poll"], 60)
        self.assertEqual(request.model_seconds["poll"], 10)
        self.assertTrue(request.as_record()["rework_hint"])
        self.assertEqual(metrics.read_codex(str(path), lambda cwd: False, set(), T0 - 10, T0 + 1000), [])

    def test_claude_prompts_and_quota_stalls(self):
        assistant = lambda offset, mid, blocks: {"type": "assistant", "timestamp": stamp(offset), "message": {"id": mid, "usage": {"input_tokens": 1, "cache_read_input_tokens": 99}, "content": blocks}}
        human = lambda offset, text: {"type": "user", "timestamp": stamp(offset), "cwd": "/x/velune", "origin": {"kind": "human"}, "message": {"content": text}}
        path = self.root / "claude/proj/session.jsonl"
        write_jsonl(path, [
            human(0, "请修复"),
            assistant(4, "m1", [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo test -p core"}}]),
            {"type": "user", "timestamp": stamp(64), "cwd": "/x/velune", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1"}]}},
            assistant(70, "m2", [{"type": "text", "text": "done"}]),
            assistant(70, "m2", [{"type": "text", "text": "split block of the same response"}]),
            {"type": "queue-operation", "timestamp": stamp(3670), "content": "Your claude.ai usage limit has reset. Continue."},
            {"type": "user", "timestamp": stamp(3671), "cwd": "/x/velune", "isMeta": True, "origin": {"kind": "human"}, "message": {"content": "[Image]"}},
        ])
        requests, stalls = metrics.read_claude(str(path), lambda cwd: "velune" in cwd, T0 - 10, T0 + 5000)
        [request] = requests
        self.assertEqual((request.model_calls, request.end - request.start), (2, 70))
        self.assertEqual(request.contexts, [100, 100])
        self.assertEqual(request.tool_seconds["test"], 60)
        self.assertEqual(stalls, [(T0 + 70, T0 + 3670)])

    def test_fix_line_age(self):
        repo = self.root / "repo"
        repo.mkdir()
        git = lambda *args, when: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", *args],
                                                cwd=repo, check=True, capture_output=True, env={**os.environ, "GIT_COMMITTER_DATE": f"@{when}", "GIT_AUTHOR_DATE": f"@{when}"})
        git("init", "-q", "-b", "develop", when=T0)
        (repo / "a.rs").write_text("old\n")
        git("add", ".", when=T0 - 30 * 86400)
        git("commit", "-qm", "feat: old", when=T0 - 30 * 86400)
        (repo / "a.rs").write_text("old\nnew\n")
        git("commit", "-qam", "feat: new", when=T0 - 86400)
        (repo / "a.rs").write_text("fixed\n")
        git("commit", "-qam", "fix: both lines", when=T0)
        periods = metrics.read_git(str(repo), "develop", T0 - 40 * 86400, T0 + 10, "week", blame_limit=5)
        week = periods[metrics.period_of(T0, "week")]
        self.assertEqual(week["types"]["fix"], 1)
        self.assertEqual(sorted(round(age) for age in week["fix_ages"]), [1, 30])
        report = metrics.summarize([], [], periods, "week")
        self.assertEqual(report[metrics.period_of(T0, "week")]["rework"]["fresh_7d"], 0.5)


if __name__ == "__main__":
    unittest.main()
