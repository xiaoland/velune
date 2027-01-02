#!/usr/bin/env python3
"""Synthetic log report contract checks, with no access to daily data."""
import importlib.util
import json
import tempfile
import unittest
import zlib
from pathlib import Path

spec = importlib.util.spec_from_file_location("log_report", Path(__file__).with_name("log-report.py"))
reporter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reporter)

SESSION = "a" * 64
RUNTIME = "fixture-runtime"


def event(minute, name, **fields):
    return {
        "timestamp": f"2026-01-01T00:{minute:02}:00Z",
        "level": "INFO",
        "target": "velune_fixture",
        "fields": {"event": name, "logical_conversation_id_sha256": SESSION,
                   "runtime_id": RUNTIME, **fields},
    }


def data(rows):
    return b"".join(json.dumps(row).encode() + b"\n" for row in rows)


class ReportTest(unittest.TestCase):
    def test_reports_legacy_and_archive_with_comparison(self):
        summary = event(1, "velune.operation.summary", **{
            "velune.operation": "bindings.await_changes", "count": 20,
            "p50_ms": 10, "p95_ms": 100, "max_ms": 150,
            "histogram": "[[10,18],[100,1],[150,1]]",
        })
        failure = event(2, "operation_failed", code="timeout", phase="history",
                        **{"error.type": "defect", "velune.operation.id": "fixture-op",
                           "detail": "private text must never be printed"})
        terminal_failure = event(3, "velune.operation.completed", **{
            "velune.operation.id": "fixture-op", "velune.outcome": "failure",
        })
        first = [summary, failure, terminal_failure, event(4, "slow_owner_step", elapsed_ms=65),
                 event(5, "native_process_lifecycle", process_id="fixture-process", phase="started"),
                 event(6, "native_process_exit", process_id="fixture-process", phase="exited", reason="stdout_eof"),
                 event(7, "reminder_delivery", phase="delivered", reminder_sequence=1, turn_operation_id="missing"),
                 event(8, "reminder_delivery", phase="delivered", reminder_sequence=2, turn_operation_id="answered"),
                 event(9, "velune.execution.turn.finished", **{"velune.operation.id": "answered", "velune.outcome": "success"}),
                 event(10, "reminder_delivery", phase="delivered", reminder_sequence=3, turn_operation_id="late"),
                 event(11, "reminder_delivery", phase="delivered", reminder_id="native-run"),
                 event(12, "reminder_response", phase="observed", reminder_id="native-run"),
                 event(20, "native_retry", phase="waiting", reason="fixture_retry", attempt=1)]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "velune.2026-01-01.jsonl.zlib"
            archive.write_bytes(zlib.compress(data(first[:6])))
            active = root / "velune.2026-01-02.jsonl"
            active.write_bytes(data(first[6:]))
            baseline = reporter.read_directory(root, None, None, 15)
            self.assertEqual(baseline["failures"][0]["count"], 1)
            self.assertEqual(len(baseline["repeated_failures"]), 0)
            self.assertEqual(baseline["duration_distributions"][0]["count"], 1)
            poll = next(row for row in baseline["duration_distributions"]
                        if row["key"][1] == "bindings.await_changes")
            self.assertEqual((poll["count"], poll["p50_ms"], poll["p95_ms"], poll["max_ms"]), (20, 10, 100, 150))
            self.assertEqual(baseline["abnormal_process_exits"][0]["count"], 1)
            self.assertEqual(baseline["reminders_pending_observation"], 2)
            self.assertNotIn("private text", json.dumps(baseline))
            # Simulate interrupted publication: the raw shard remains authoritative.
            archive.with_suffix("").write_bytes(data(first[:6]))
            active.write_bytes(data(first[6:] + [
                event(21, "operation_failed", code="timeout", phase="history",
                      **{"error.type": "defect", "velune.operation.id": "second-op"}),
                event(22, "slow_owner_step", elapsed_ms=800),
                event(59, "native_retry", phase="waiting", reason="new_retry", attempt=1),
            ]))
            current = reporter.read_directory(root, None, None, 15)
            self.assertEqual(current["coverage"]["invalid_lines"], 0)
            self.assertEqual(current["repeated_failures"][0]["count"], 2)
            self.assertEqual(current["reminders_pending_observation"], 0)
            self.assertEqual(sum(row["count"] for row in current["reminders_without_response"]), 2)
            comparison = reporter.compare(current, baseline)
            self.assertTrue(any(row["status"] == "new" and row["category"] == "repeated_failures" for row in comparison))
            self.assertTrue(any(row["status"] == "worse" and row["category"] == "duration_distributions" for row in comparison))

    def test_failed_archive_and_partial_line_are_visible(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "velune.1.jsonl.zlib").write_bytes(b"bad archive")
            (root / "velune.2.jsonl").write_bytes(data([event(1, "fixture")]) + b"{")
            report = reporter.read_directory(root, None, None, 10)
            self.assertEqual(report["coverage"]["invalid_lines"], 1)
            self.assertEqual(report["coverage"]["unreadable_shards"], 1)


if __name__ == "__main__":
    unittest.main()
