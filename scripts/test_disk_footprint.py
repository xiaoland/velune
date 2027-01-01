import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import disk_footprint as disk
import host_admission as admission
import reclaim_worktree as reclaim
from macos_identity import prepare_development_home


class DiskFootprintTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=os.getenv("VELUNE_TEST_TMP"))
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name).resolve()
        self.home = root / "home"
        self.var_tmp = root / "private/var/tmp"
        self.tmp = root / "tmp"
        self.internal = root / "private/tmp"
        for directory in (self.home, self.var_tmp, self.tmp, self.internal):
            directory.mkdir(parents=True)
        for mock in (patch.object(disk, "DATA_VOLUME", root), patch.object(disk, "VAR_TMP", self.var_tmp),
                     patch.object(disk, "DEVELOPMENT_TEMP", self.internal),
                     patch.dict(os.environ, {"HOME": str(self.home), "TMPDIR": str(self.tmp),
                                             "VELUNE_ADMISSION_LOG_DIR": str(root / "logs")})):
            mock.start()
            self.addCleanup(mock.stop)
        self.eligible = [self.home / ".velune-dev/123456abcdef",
                         self.tmp / "velune-runtime-contract-idle", self.var_tmp / "velune-other-task"]
        self.working = self.tmp / "velune-detached-shutdown-active"
        self.simulator = self.home / "Library/Developer/CoreSimulator"
        self.protected = [self.home / ".velune-dev/unmarked", self.home / ".velune",
                          self.home / "Library/Application Support/Velune Daily", self.simulator,
                          self.tmp / "velune-unknown-test", self.working, self.var_tmp / "unrelated",
                          self.internal / "velune-macos-fixture", self.internal / "velune-native-composer-fixture"]
        prepare_development_home(self.eligible[0], self.eligible[0].name, self.home)
        recent = self.home / ".velune-dev/abcdef123456"
        accessed = self.home / ".velune-dev/012345abcdef"
        prepare_development_home(recent, recent.name, self.home)
        prepare_development_home(accessed, accessed.name, self.home)
        self.protected.extend([recent, accessed])
        old = time.time() - 4 * 86400
        for entry in self.eligible + self.protected:
            entry.mkdir(parents=True, exist_ok=True)
            (entry / "data").write_bytes(b"development" * 1024)
            for child in (*entry.iterdir(), entry):
                os.utime(child, (old, old))
        os.utime(recent / "data", None)
        os.utime(accessed / "data", (time.time(), old))
        self.link = self.tmp / "velune-acp-control-peer-symlink"
        self.link.symlink_to(self.protected[1], target_is_directory=True)

    def active_process(self):
        if not shutil.which("lsof"):
            self.skipTest("lsof required to observe the active fixture")
        child = subprocess.Popen([sys.executable, "-c", "import sys; f = open(sys.argv[1]); print('ready', flush=True); sys.stdin.read()",
                                  str(self.working / "data")], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(child.communicate, "", 5)
        self.assertEqual(child.stdout.readline(), "ready\n")

    def reclaim(self, *flags, exit_code=0):
        output = io.StringIO()
        args = ["reclaim", "--development-days", "2", "--var-tmp-days", "3", "--test-hours", "12", *flags]
        with patch.object(sys, "argv", args), contextlib.redirect_stdout(output):
            self.assertEqual(reclaim.main(), exit_code)
        return output.getvalue()

    def test_report_json_counts_and_activity(self):
        self.active_process()
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            self.assertEqual(admission.main(["report", "--json", "--disk-min-free-gib", "1000000"]), 0)
        data = json.loads(output.getvalue())["disk"]
        self.assertTrue(data["below_threshold"])
        groups = data["categories"]
        self.assertEqual({name: group["count"] for name, group in groups.items()},
                         {"development_homes": 4, "var_tmp": 1, "test_tmp": 2, "core_simulator": 1,
                          "macos_runtime_tmp": 1, "macos_composer_tmp": 1})
        self.assertTrue(groups["test_tmp"]["in_use"])
        self.assertGreater(groups["test_tmp"]["bytes"], 0)
        self.assertLessEqual(groups["development_homes"]["oldest_modified_at"],
                             groups["development_homes"]["newest_modified_at"])

    def test_reclaim_default_only_lists(self):
        self.active_process()
        output = self.reclaim()
        for entry in self.eligible:
            self.assertIn(str(entry), output)
        for entry in self.eligible + self.protected:
            self.assertTrue(entry.exists(), entry)
        self.assertTrue(self.link.is_symlink())

    def test_reclaim_apply_removes_only_eligible_entries(self):
        self.active_process()
        output = self.reclaim("--apply")
        self.assertIn("实际腾出", output)
        for entry in self.eligible:
            self.assertFalse(entry.exists(), entry)
        for entry in self.protected:
            self.assertTrue((entry / "data").is_file(), entry)
        self.assertTrue(self.link.is_symlink())

    def test_reclaim_keeps_entries_if_process_recheck_fails(self):
        with patch.object(disk, "open_entries", side_effect=[set(), None]):
            self.assertIn("无法重新确认进程占用", self.reclaim("--apply", exit_code=1))
        for entry in self.eligible:
            self.assertTrue(entry.exists(), entry)


if __name__ == "__main__":
    unittest.main()
