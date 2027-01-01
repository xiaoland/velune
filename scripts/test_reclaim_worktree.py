import json
import signal
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

import reclaim_worktree as reclaim


class ReclaimTests(unittest.TestCase):
    workspace = Path("/dev/.worktrees/velune/task")
    primary = Path("/dev/velune")
    other = Path("/dev/.worktrees/velune/task-other")
    daily = Path("/home/user/.velune")
    protected = [primary, other, daily]
    build = reclaim.Process(42, 1, reclaim.UID, "S", "start", "cargo", "cargo build")

    def eligible(self, proc, cwd, children=()):
        rows = {p.pid: p for p in (proc, *children)}
        return reclaim.residual(proc, cwd, self.workspace, self.protected, rows)

    def test_cwd_and_command_attribution(self):
        self.assertTrue(self.eligible(self.build, self.workspace / "packages"))
        for name in ("swift", "swift-build", "xcodebuild", "gradle"):
            proc = replace(self.build, tool=name, args=f"{name} --build-dir={self.workspace}/build")
            self.assertTrue(self.eligible(proc, Path("/tmp")))
        sibling = replace(self.build, args=f"cargo --manifest-path={self.workspace}-other/Cargo.toml")
        self.assertFalse(self.eligible(sibling, Path("/tmp")))

    def test_foreign_owners_override_a_target_reference(self):
        proc = replace(self.build, args=f"cargo --manifest-path={self.workspace}/Cargo.toml")
        for cwd in self.protected + [None]:
            self.assertFalse(self.eligible(proc, cwd))
        self.assertFalse(self.eligible(replace(proc, args=f"cargo {self.primary}/build"), self.workspace))
        self.assertFalse(self.eligible(replace(proc, uid=reclaim.UID + 1), self.workspace))
        self.assertFalse(self.eligible(replace(proc, parent=17), self.workspace))

    def test_agents_and_daily_app_are_never_build_candidates(self):
        for tool in ("codex", "claude", "acpsub", "Velune", "VeluneDev"):
            proc = replace(self.build, tool=tool, args=f"{tool} {self.workspace}")
            child = replace(proc, pid=43, parent=self.build.pid)
            self.assertFalse(self.eligible(proc, self.workspace))
            if tool in {"codex", "claude", "acpsub"}:
                self.assertFalse(self.eligible(self.build, self.workspace, (child,)))

    def test_only_dead_target_leases(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            for pid, cwd in [(42, self.workspace), (43, self.workspace), (44, self.other), (-1, self.workspace)]:
                (directory / f"lease-{pid}.json").write_text(json.dumps({"pid": pid, "cwd": str(cwd)}))
            with patch.object(reclaim, "alive", side_effect=lambda pid: pid == 43):
                found = list(reclaim.dead_leases(directory, self.workspace, self.protected))
            self.assertEqual(found, [directory / "lease-42.json"])
            self.assertTrue(found[0].exists())

    def test_gradle_busy_or_unknown_blocks_both_daemon_types(self):
        gradle = replace(self.build, tool="java",
                         args="java -Xmx3g org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.13")
        kotlin = replace(gradle, pid=43, args="java org.jetbrains.kotlin.daemon.KotlinCompileDaemon")
        client = replace(gradle, pid=44, args="java org.gradle.wrapper.GradleWrapperMain assembleDebug")
        rows = {p.pid: p for p in (gradle, kotlin, client)}
        self.assertFalse(reclaim.shared_daemons(rows)[0])
        del rows[client.pid]
        with tempfile.TemporaryDirectory() as temporary, patch.object(
                reclaim, "working_dirs", return_value={gradle.pid: Path(temporary)}):
            log = Path(temporary) / "daemon-42.out.log"
            self.assertFalse(reclaim.shared_daemons(rows)[0])
            log.write_text("DaemonRegistryUpdater] Marking the daemon as idle,\n"
                           "DefaultIncomingConnectionHandler] Received command: Build{\n")
            self.assertFalse(reclaim.shared_daemons(rows)[0])
            with patch.object(reclaim.subprocess, "run") as lsof:
                lsof.return_value.stdout = lsof.return_value.stderr = ""
                lsof.return_value.returncode = 1
                with log.open("a") as output:
                    output.write("DaemonRegistryUpdater] Marking the daemon as idle,\n")
                self.assertEqual(reclaim.shared_daemons(rows), ([gradle, kotlin], None))
                lsof.return_value.stdout = "Kotlin has an established connection"
                self.assertFalse(reclaim.shared_daemons(rows)[0])

    def test_terminate_escalates_only_for_the_same_eligible_pid(self):
        with patch.object(reclaim, "processes", return_value={42: self.build}) as snapshot, \
                patch.object(reclaim.time, "sleep"), patch.object(reclaim.os, "kill") as kill:
            def on_signal(pid, sig):
                if sig == signal.SIGKILL:
                    snapshot.return_value = {}
            kill.side_effect = on_signal
            reclaim.terminate(self.build, lambda _: True)
            self.assertEqual([call.args for call in kill.call_args_list],
                             [(42, signal.SIGTERM), (42, signal.SIGKILL)])
            kill.reset_mock()
            snapshot.return_value = {42: replace(self.build, started="different")}
            reclaim.terminate(self.build, lambda _: True)
            kill.assert_not_called()


if __name__ == "__main__":
    unittest.main()
