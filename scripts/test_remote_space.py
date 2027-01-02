"""Remote admission under disk pressure, without SSH or real compiler jobs."""
import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import remote_build as client
import remote_build_worker as worker
from remote_build_worker import GIB


class RemoteSpaceTests(unittest.TestCase):
    def test_host_tuning_changes_reclaim_without_lowering_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "build-headroom-gib").write_text("6")
            (root / "reclaim-batch-gib").write_text("7.5")
            with patch.object(worker, "free_bytes", return_value=26 * GIB):
                self.assertEqual(worker.pressure_target(root), 0)
                self.assertEqual(worker.pressure_target(root, 30 * GIB), 43.5 * GIB)
            with patch.object(worker, "free_bytes", return_value=25 * GIB):
                self.assertEqual(worker.pressure_target(root), 33.5 * GIB)
                (root / "min-free-gib").write_text("30")
                self.assertEqual(worker.pressure_target(root), 43.5 * GIB)

    def test_invalid_tuning_uses_defaults_without_disabling_reclamation(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(worker, "free_bytes", return_value=28 * GIB):
            root = Path(directory)
            for invalid in ("", "nan", "-1", "inf", "1e308", "oops"):
                for name in ("min-free-gib", "build-headroom-gib", "reclaim-batch-gib"):
                    (root / name).write_text(invalid)
                self.assertEqual(worker.pressure_target(root), 48 * GIB)

    def test_full_pool_recovers_and_rechecks_before_selecting(self):
        free = {"first": 9, "second": 15}
        attempts = []

        def probe(host, required):
            if free[host] * GIB < required:
                raise client.HostFull(host)
            return False

        def reserve(host, operation, key, required):
            self.assertEqual(operation, "reserve")
            self.assertEqual(required, worker.APPLE_START_FREE_BYTES)
            attempts.append(host)
            # Successful cleanup on the first host still left too little disk space.
            free[host] += 8
            return 0

        with patch.object(client, "configured_hosts", return_value=list(free)), \
                patch.object(client, "check_connection", side_effect=probe), \
                patch.object(client, "worker", side_effect=reserve):
            self.assertEqual(client.reachable_host(required_free=worker.APPLE_START_FREE_BYTES), "second")
            self.assertEqual(attempts, ["first", "second"])
            attempts.clear()
            self.assertEqual(client.reachable_host(required_free=worker.APPLE_START_FREE_BYTES), "second")
            self.assertEqual(attempts, [])

    def test_reclaims_before_apple_admission_fails_and_stops_at_target(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "min-free-gib").write_text("8")
            caches = []
            for index, letter in enumerate("abc"):
                mirror = root / "worktrees" / (letter * 32)
                incremental = mirror / "target/debug/incremental"
                incremental.mkdir(parents=True)
                (mirror / "target/debug/deps").mkdir()
                (mirror / "app.apk").write_bytes(b"apk")
                stamp = time.time() - 7200 + index
                os.utime(mirror, (stamp, stamp))
                caches.append(incremental)

            def free(_):
                return (25 + 12 * sum(not cache.exists() for cache in caches)) * GIB

            with patch.object(worker, "free_bytes", side_effect=free):
                worker.reclaim_for_build(root)
            self.assertEqual([p.exists() for p in caches], [False, False, True])
            for path in caches:
                self.assertTrue((path.parent / "deps").is_dir())
                self.assertEqual((path.parents[2] / "app.apk").read_bytes(), b"apk")
            self.assertEqual(worker.low_free(root), 8 * GIB)

    def test_no_extra_scan_when_space_is_healthy_or_another_request_recovered(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(worker, "prune") as prune:
            root = Path(directory).resolve()
            with patch.object(worker, "free_bytes", side_effect=[40 * GIB, 10 * GIB, 48 * GIB]):
                worker.reclaim_for_build(root)
                worker.reclaim_for_build(root)
            prune.assert_not_called()

    def test_job_rechecks_after_queue_before_starting_tool(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            mirror = root / "worktrees" / ("a" * 32)
            (mirror / "source").mkdir(parents=True)
            events = []

            def recover(*args, **kwargs):
                with worker.file_lock(root / "build.lock", wait=False) as idle:
                    self.assertFalse(idle)
                events.append("reclaim")

            with patch.object(worker, "connected"), patch.object(worker, "parallelism", return_value=1), \
                    patch.object(worker, "reclaim_for_build", side_effect=recover), \
                    patch.object(worker, "scoped", side_effect=lambda cmd, env: (cmd, env)), \
                    patch.object(worker, "run", side_effect=lambda *a, **kw: events.append("start")):
                worker.build(root, mirror, "apple", "test")
            self.assertEqual(events, ["reclaim", "start"])


if __name__ == "__main__":
    unittest.main()
