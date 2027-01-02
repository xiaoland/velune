"""Regression checks for target-side Codex holder evidence."""
import json
import os
from pathlib import Path
import plistlib
import sqlite3
import subprocess
import tempfile
import types
import unittest
from unittest.mock import patch

HELPER = Path(__file__).resolve().parents[1] / "resources/control_owner.py"


def load_helper():
    path = Path(os.environ.get("CONTROL_OWNER_TEST_HELPER", HELPER))
    module = types.ModuleType("control_owner")
    # Older revisions ran the stdin request at import time.
    source = path.read_text().split("\n\ntry:\n    request =", 1)[0]
    exec(compile(source, str(path), "exec"), module.__dict__)
    return module


class ControlOwner(unittest.TestCase):
    def setUp(self):
        self.helper = load_helper()
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.lock = self.root / "thread-writer-locks/a.lock"
        self.bundle = self.root / "ChatGPT.app"
        nested = self.bundle / "Contents/Resources/Codex.app"
        for bundle, name in [(self.bundle, "ChatGPT"), (nested, "Nested Codex")]:
            (bundle / "Contents").mkdir(parents=True, exist_ok=True)
            (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps({"CFBundleName": name}))
        self.binary = nested / "Contents/MacOS/codex"

    def inspect(self, parent_in_app=True, system_file=False):
        parent = self.bundle / "Contents/MacOS/ChatGPT" if parent_in_app else self.root / "python3"
        paths = [self.lock]
        denied = self.root / "denied-system-file"
        if system_file:
            paths.append(denied)
        def socket(path):
            if path == denied:
                raise PermissionError("system file")
            return False
        with (patch.object(self.helper, "run", side_effect=["123\n", "".join(f"n{p}\n" for p in paths)]),
              patch.object(self.helper, "process_identity", side_effect=lambda pid: (os.getuid(), 42 if pid == 123 else 1, "start", 1000)),
              patch.object(self.helper, "executable", side_effect=lambda pid: str(self.binary if pid == 123 else parent)),
              patch.object(Path, "is_socket", socket)):
            return self.helper.inspect(str(self.lock))

    def test_unstatable_system_file_does_not_hide_holder(self):
        self.assertEqual(self.inspect(system_file=True)["locks"], [str(self.lock)])

    def test_nested_bundle_uses_outer_application_name(self):
        self.assertEqual(self.inspect()["name"], "ChatGPT")

    def test_binary_borrowed_by_python_is_codex(self):
        self.assertEqual(self.inspect(parent_in_app=False)["name"], "Codex")

    def test_display_preserves_identified_owner_when_descriptor_scan_times_out(self):
        with (patch.object(self.helper, "run", side_effect=["123\n", subprocess.TimeoutExpired("lsof", 2)]),
              patch.object(self.helper, "process_identity", return_value=(os.getuid(), 1, "start", 1000)),
              patch.object(self.helper, "executable", return_value=str(self.binary))):
            result = self.helper.inspect(str(self.lock), partial=True)
        self.assertTrue(result["timed_out"])
        self.assertEqual(result["owner"]["name"], "Codex")
        self.assertEqual(result["owner"]["locks"], [])

    def snapshot_fixture(self):
        rollout = self.root / "rollout.jsonl"
        state, queue = self.root / "state_5.sqlite", self.root / "queue_1.sqlite"
        with sqlite3.connect(state) as db:
            db.execute("CREATE TABLE threads (id TEXT, rollout_path TEXT, archived INTEGER)")
            db.execute("INSERT INTO threads VALUES ('a', ?, 0)", (str(rollout),))
        with sqlite3.connect(queue) as db:
            db.execute("CREATE TABLE queued_items (thread_id TEXT)")
        owner = {"locks": [str(self.lock)], "state_db": str(state), "queue_db": str(queue)}
        header = b'{"type":"session_meta","payload":{"id":"a"}}\n'
        boundary = b'{"type":"event_msg","timestampUnixMs":1200,"payload":{"type":"task_started","turn_id":"turn"}}\n'
        return owner, rollout, header, boundary

    def test_tail_window_may_start_inside_utf8_character(self):
        owner, rollout, header, boundary = self.snapshot_fixture()
        prefix = b'{"type":"message","text":"'
        end = b'"}\n' + boundary
        # Set the old window start at byte two of the first multibyte character.
        padding = b"x" * (256 * 1024 - len(end) - 2)
        rollout.write_bytes(header + prefix + "中".encode() + padding + end)
        self.assertIn("task_started", self.helper.disk_snapshot(owner)["a"]["tail"])

    def test_long_turn_beyond_tail_is_returned_compactly(self):
        owner, rollout, header, boundary = self.snapshot_fixture()
        large = b'{"type":"response_item","payload":"' + b"x" * (5 * 1024 * 1024) + b'"}\n'
        rollout.write_bytes(header + boundary + large)
        sample = self.helper.disk_snapshot(owner)["a"]
        self.assertTrue("task_started" in sample["tail"])
        self.assertLess(len(sample["tail"]), 4096)

    def test_same_file_reuses_boundary_but_queue_is_checked_again(self):
        owner, rollout, header, boundary = self.snapshot_fixture()
        rollout.write_bytes(header + boundary)
        first = self.helper.disk_snapshot(owner)
        with sqlite3.connect(owner["queue_db"]) as db:
            db.execute("INSERT INTO queued_items VALUES ('a')")
        with patch.object(self.helper, "latest_boundary", side_effect=AssertionError("scanned unchanged rollout")):
            second = self.helper.disk_snapshot(owner, first)
        self.assertEqual(second["a"]["tail"], first["a"]["tail"])
        self.assertEqual(second["a"]["pending"], 1)
        self.assertNotEqual(second["a"]["fingerprint"], first["a"]["fingerprint"])
        rollout.write_bytes(header + boundary.replace(b"task_started", b"task_complete"))
        third = self.helper.disk_snapshot(owner, second)
        self.assertTrue("task_complete" in third["a"]["tail"])
        self.assertNotEqual(third["a"]["stamp"], second["a"]["stamp"])

    def test_scan_limit_and_corrupt_newer_record_are_unknown(self):
        owner, rollout, header, boundary = self.snapshot_fixture()
        rollout.write_bytes(header + boundary + b'{"type":"message","text":"' + b"x" * 1024 + b'"}\n')
        with patch.object(self.helper, "ROLLOUT_SCAN_BYTES", 512):
            self.assertEqual(self.helper.disk_snapshot(owner)["a"]["tail"], "")
        rollout.write_bytes(header + boundary + b'{invalid}\n')
        self.assertEqual(self.helper.disk_snapshot(owner)["a"]["tail"], "")

    def test_observation_reads_native_queue_and_watches_completion(self):
        owner, rollout, header, boundary = self.snapshot_fixture()
        rollout.write_bytes(header + boundary)
        with sqlite3.connect(owner["queue_db"]) as db:
            db.execute("DROP TABLE queued_items")
            db.execute("CREATE TABLE queued_items (id TEXT, thread_id TEXT, payload_json TEXT, queue_order INTEGER)")
            payload = {"UserInput": {"client_id": "submission", "content": [{"type": "text", "text": "hello"}]}}
            db.execute("INSERT INTO queued_items VALUES ('q', 'a', ?, 0)", (json.dumps(payload),))
        before = self.helper.watch_snapshot(self.helper.watched_paths(owner))
        queue, _, status = self.helper.queue_snapshot(owner, "a")
        self.assertEqual(status, "ok")
        self.assertEqual(queue, [{"id": "q", "payload": payload}])
        result = self.helper.observation_snapshot(owner, before, {}, 5000)
        self.assertEqual(result["samples"]["a"]["pending"], 1)
        self.assertIsNotNone(result["watch"])
        self.assertEqual(result["watch"], self.helper.watch_snapshot(result["watch"]))
        partial = self.helper.observation_snapshot(owner, before, {}, 0)
        self.assertTrue(partial["timed_out"])
        self.assertEqual(partial["samples"], {})
        rollout.write_bytes(header + boundary.replace(b"task_started", b"task_complete"))
        self.assertNotEqual(result["watch"], self.helper.watch_snapshot(result["watch"]))


if __name__ == "__main__":
    unittest.main()
