#!/usr/bin/env python3
"""Exercise the real admission entry points against isolated locks and samples."""

import fcntl
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

import build_gate as gate
from admission_eval_fixture import inject_samples


@unittest.skipUnless(sys.platform == "darwin", "uses Darwin lockf")
class BuildPriorityTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.lock = self.root / "agent-build.lock"
        self.state = self.root / "state"
        self.scripts = self.root / "scripts"
        self.scripts.mkdir()
        source = Path(__file__).resolve().parent
        for path in [*source.glob("*.py"), source / "agent-build", source / "admit"]:
            shutil.copy2(path, self.scripts / path.name)
        self.agent = self.scripts / "agent-build"
        self.admit = self.scripts / "host_admission.py"
        # Inject samples in the isolated copy, including when invoked by shell
        # wrappers. No real host reads or disk reclamation during this suite.
        inject_samples(self.scripts)
        self.sample = self.root / "sample.json"
        self.resources(8)
        self.env = {**os.environ, "VELUNE_BUILD_LOCK_PATH": str(self.lock),
                    "VELUNE_ADMISSION_DIR": str(self.state), "VELUNE_ADMISSION_LOG_DIR": str(self.root / "logs"),
                    "VELUNE_ADMISSION_RECORDER": "0", "VELUNE_REMOTE_BUILD_HOST": "local",
                    "VELUNE_BUILD_DISK_RECLAIM": "0", "TEST_SAMPLE": str(self.sample)}
        for key in ("VELUNE_ADMISSION_LEASE", "VELUNE_BUILD_QUEUE_ID", "VELUNE_BUILD_QUEUE_DIR"):
            self.env.pop(key, None)
        self.children = []
        self.addCleanup(self.stop_children)

    def resources(self, available, pressure=2, swapout=0, **extra):
        temp = self.sample.with_suffix(".tmp")
        temp.write_text(json.dumps(dict(available_gib=available, pressure=pressure, swapout_mib_s=swapout, **extra)))
        temp.replace(self.sample)

    def stop_children(self):
        for path in self.root.glob("*.started"):
            path.with_suffix(".release").touch()
        for child in self.children:
            if child.poll() is None:
                child.terminate()
        for child in self.children:
            try:
                child.communicate(timeout=3)
            except subprocess.TimeoutExpired:
                child.kill()
                child.communicate(timeout=3)
        for path in self.root.glob("*.release"):
            path.touch()
        # On failure, release even commands orphaned by an old wrapper.
        for path in self.root.glob("*.started"):
            path.with_suffix(".release").touch()

    def start(self, argv):
        child = subprocess.Popen(argv, env=self.env, start_new_session=True, text=True,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.children.append(child)
        return child

    def command(self, name):
        return [sys.executable, "-c", '''import pathlib,sys,time
import os
p=pathlib.Path(sys.argv[1]); p.with_suffix('.started').write_text(str(os.getpid()))
while p.parent.exists() and not p.with_suffix('.release').exists(): time.sleep(.05)
''', str(self.root / name)]

    def admission(self, command, cost=1, priority=False, memory_only=False):
        options = (["--user-priority"] if priority else []) + (["--memory-only"] if memory_only else [])
        return [sys.executable, "-B", str(self.admit), "run", "--cost", str(cost), *options, "--", *command]

    def job(self, name, **options):
        return self.start(self.admission(self.command(name), **options))

    def started(self, name, child=None, timeout=30):
        deadline = time.monotonic() + timeout
        while not (self.root / f"{name}.started").exists():
            if child and child.poll() is not None:
                self.fail(child.communicate()[1])
            self.assertLess(time.monotonic(), deadline, f"{name} 未启动")
            time.sleep(.03)

    def release(self, name, child):
        (self.root / f"{name}.release").touch()
        _, error = child.communicate(timeout=30)
        self.assertEqual(child.returncode, 0, error)
        return error

    def waiting(self, child, name):
        deadline = time.monotonic() + 30
        while not any(p.name.endswith(f"-{child.pid}.json") for p in self.state.glob("wait-*.json")):
            if child.poll() is not None:
                self.fail(child.communicate()[1])
            self.assertLess(time.monotonic(), deadline, f"{name} 未登记")
            time.sleep(.03)
        self.assertFalse((self.root / f"{name}.started").exists())

    def test_two_small_builds_can_run_together(self):
        first = self.job("first")
        self.started("first", first)
        second = self.job("second")
        self.started("second", second, timeout=3)
        self.release("first", first)
        self.release("second", second)

    def test_agent_build_also_uses_dynamic_admission(self):
        first = self.start([str(self.agent), *self.command("first")])
        self.started("first", first)
        second = self.job("second")
        self.started("second", second, timeout=3)
        self.release("first", first)
        self.release("second", second)

    def test_large_job_blocks_large_but_allows_small(self):
        self.resources(7)
        large = self.job("large", cost=4)
        self.started("large", large)
        next_large = self.job("next-large", cost=4)
        self.waiting(next_large, "next-large")
        small = self.job("small", cost=.5)
        self.started("small", small)
        self.assertFalse((self.root / "next-large.started").exists())
        self.release("small", small)
        self.release("large", large)
        self.started("next-large", next_large)
        self.release("next-large", next_large)

    def test_light_jobs_do_not_hold_back_the_only_large_job(self):
        self.resources(2.6)
        light = self.job("light", cost=.3)
        self.started("light", light)
        large = self.job("large", cost=4)
        self.started("large", large)
        next_large = self.job("next-large", cost=4)
        self.waiting(next_large, "next-large")
        time.sleep(.5)
        self.assertFalse((self.root / "next-large.started").exists())
        self.release("light", light)
        self.release("large", large)
        self.started("next-large", next_large)
        self.release("next-large", next_large)

    def test_swapping_blocks_parallel_admission(self):
        first = self.job("first")
        self.started("first", first)
        self.resources(8, swapout=80)
        second = self.job("second")
        self.waiting(second, "second")
        time.sleep(.5)
        self.assertFalse((self.root / "second.started").exists())
        self.resources(8)
        self.started("second", second)
        self.release("second", second)
        self.release("first", first)

    def test_priority_drains_running_jobs_and_is_next(self):
        first = self.job("first", cost=7)
        self.started("first", first)
        next_job = self.job("agent", cost=7)
        self.waiting(next_job, "agent")
        priority = self.job("priority", priority=True)
        self.waiting(priority, "priority")
        self.release("first", first)
        self.started("priority", priority)
        self.assertFalse((self.root / "agent.started").exists())
        self.release("priority", priority)
        self.started("agent", next_job)
        self.release("agent", next_job)

    def test_old_and_new_lock_exclude_each_other(self):
        old = self.start([gate.LOCKF, "-k", str(self.lock), *self.command("old")])
        self.started("old", old)
        new = self.job("new")
        self.waiting(new, "new")
        self.release("old", old)
        self.started("new", new)
        probe = subprocess.run([gate.LOCKF, "-k", "-t", "0", str(self.lock), "/usr/bin/true"])
        self.assertNotEqual(probe.returncode, 0)
        self.release("new", new)
        self.assertEqual(subprocess.run([gate.LOCKF, "-k", "-t", "0", str(self.lock), "/usr/bin/true"]).returncode, 0)

    def test_cancel_and_kill_release_resources(self):
        first = self.job("first", cost=7)
        self.started("first", first)
        canceled = self.job("canceled", cost=7)
        self.waiting(canceled, "canceled")
        canceled.terminate()
        canceled.communicate(timeout=5)
        self.assertNotEqual(canceled.returncode, 0)
        child_pid = int((self.root / "first.started").read_text())
        first.kill()
        first.wait(timeout=5)
        # Simulate the already-running old pressure recorder deleting its view.
        (self.state / f"lease-{first.pid}.json").unlink(missing_ok=True)
        next_job = self.job("next", cost=7)
        self.started("next", next_job)
        self.release("next", next_job)
        import process_identity
        self.assertIsNone(process_identity.start_time(child_pid))
        self.assertFalse((self.root / "canceled.started").exists())
        (self.root / "first.release").touch()

    def test_aged_large_job_stops_backfill(self):
        self.env["TEST_BACKFILL_SECONDS"] = ".4"
        self.resources(7)
        first = self.job("first", cost=4)
        self.started("first", first)
        large = self.job("large", cost=4)
        self.waiting(large, "large")
        time.sleep(.5)
        small = self.job("small", cost=.5)
        self.waiting(small, "small")
        time.sleep(.4)
        self.assertFalse((self.root / "small.started").exists())
        self.release("first", first)
        self.started("large", large)
        self.started("small", small)
        self.release("small", small)
        self.release("large", large)

    def test_critical_pressure_swap_reads_and_cpu_each_block_parallel_admission(self):
        first = self.job("first")
        self.started("first", first)
        for number, sample in enumerate((dict(pressure=4), dict(swapin=80), dict(idle_cores=.2))):
            name = f"blocked-{number}"
            self.resources(8, **sample)
            child = self.job(name)
            self.waiting(child, name)
            time.sleep(.4)
            self.assertFalse((self.root / f"{name}.started").exists())
            self.resources(8)
            self.started(name, child)
            self.release(name, child)
        self.release("first", first)

    def test_everyday_compression_does_not_block_parallel_admission(self):
        # This Mac averages 650 MiB/s over weeks and about 2700 during one build.
        self.resources(8, compression_mib_s=2700)
        first = self.job("first")
        self.started("first", first)
        second = self.job("second")
        self.started("second", second)
        self.release("second", second)
        self.release("first", first)

    def test_wait_notice_repeats_only_when_the_reason_changes(self):
        self.resources(2)
        first = self.job("first", cost=4)
        self.started("first", first)
        second = self.job("second", cost=4)
        self.waiting(second, "second")
        for available in (2.1, 2.2, 2.3):
            self.resources(available)
            time.sleep(.3)
        self.release("first", first)
        self.started("second", second)
        output = self.release("second", second)
        self.assertEqual(output.count("内存余量"), 1, output)

    def test_new_agent_admit_and_cargo_entries_reenter(self):
        cargo = [sys.executable, "-B", str(self.scripts / "build_gate.py"), *self.command("nested")]
        command = [str(self.agent), *self.admission([str(self.agent), *cargo], cost=99)]
        child = self.start(self.admission(command, cost=1))
        self.started("nested", child)
        self.assertEqual(len(list(self.state.glob("lease-*.json"))), 1)
        self.release("nested", child)

    def test_agent_build_wrapped_admit_uses_inner_cost_once(self):
        parent = self.start([str(self.agent), str(self.scripts / "admit"), "--cost", ".5", "--", *self.command("nested")])
        self.started("nested", parent)
        leases = list(self.state.glob("active-*.json"))
        self.assertEqual(len(leases), 1)
        self.assertEqual(json.loads(leases[0].read_text())["cost"], .5)
        self.release("nested", parent)

    def test_admit_uses_actual_cargo_shim_with_existing_lease(self):
        shim, fake = self.root / "shim", self.root / "fake-cargo"
        shim.mkdir()
        fake.mkdir()
        shutil.copy2(Path(__file__).with_name("cargo-shim"), shim / "cargo")
        marker = self.root / "cargo-ran"
        (fake / "cargo").write_text(f'#!/bin/sh\nprintf "%s" "$1" > "{marker}"\n')
        (fake / "cargo").chmod(0o755)
        self.env["PATH"] = os.pathsep.join((str(shim), str(fake), self.env.get("PATH", os.defpath)))
        self.env["HOME"] = str(self.root)  # this Mac may ban agent builds
        old = self.start([gate.LOCKF, "-k", str(self.lock), *self.command("old")])
        self.started("old", old)
        child = self.start(self.admission([str(shim / "cargo"), "check"], memory_only=True))
        _, stderr = child.communicate(timeout=30)
        self.assertEqual(child.returncode, 0, stderr)
        self.assertEqual(marker.read_text(), "check")
        self.release("old", old)

    def test_missing_or_expired_request_never_launches(self):
        self.env["VELUNE_BUILD_QUEUE_ID"] = "expired"
        self.env["VELUNE_BUILD_QUEUE_DIR"] = str(self.root / "request-state")
        child = self.job("expired")
        child.communicate(timeout=30)
        self.assertEqual(child.returncode, 3)
        self.assertFalse((self.root / "expired.started").exists())
        self.assertEqual(list(self.state.glob("active-*.json")), [])

    def legacy_entry(self, command):
        # Model the old installed script's path override and ancestry behavior
        # with the actual lockf binary.
        return [sys.executable, "-c", '''import os,sys
sys.path.insert(0,sys.argv[1]); import build_gate as gate
p=gate.lock_path(); argv=sys.argv[2:]
if any(gate.locks_path(a,p) for a in gate.current_ancestors()): os.execvp(argv[0],argv)
os.execv(gate.LOCKF,[gate.LOCKF,"-k",str(p),*argv])
''', str(self.scripts), *command]

    def test_new_to_legacy_to_new_reentry(self):
        child = self.job("first")
        self.started("first", child)
        nested = self.start(self.admission(self.legacy_entry(self.admission(self.command("nested"), cost=99))))
        self.started("nested", nested)
        self.assertNotEqual(subprocess.run([gate.LOCKF, "-k", "-t", "0", str(self.lock), "/usr/bin/true"]).returncode, 0)
        self.release("nested", nested)
        self.release("first", child)

    def test_legacy_to_new_reentry_bypasses_ticket_waiting_for_the_old_lock(self):
        old = self.start([gate.LOCKF, "-k", str(self.lock), "/bin/sh", "-c",
                          'touch "$1"; while [ ! -f "$2" ]; do sleep .05; done; shift 2; exec "$@"', "legacy",
                          str(self.root / "old.started"), str(self.root / "old.release"),
                          *self.admission(self.command("nested"))])
        self.started("old", old)
        waiter = self.job("waiter")
        self.waiting(waiter, "waiter")
        (self.root / "old.release").touch()
        self.started("nested", old)
        self.assertFalse((self.root / "waiter.started").exists())
        self.release("nested", old)
        self.started("waiter", waiter)
        self.release("waiter", waiter)

    def test_legacy_priority_prevents_new_admission(self):
        first = self.job("first")
        self.started("first", first)
        old = self.start([gate.LOCKF, "-k", str(self.lock.with_suffix(".priority.lock")),
                          gate.LOCKF, "-k", str(self.lock), *self.command("old")])
        deadline = time.monotonic() + 30
        while not gate.legacy_priority_pending(self.lock):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.03)
        next_job = self.job("next")
        self.waiting(next_job, "next")
        self.release("first", first)
        self.started("old", old)
        self.assertFalse((self.root / "next.started").exists())
        self.release("old", old)
        self.started("next", next_job)
        self.release("next", next_job)

    def test_memory_only_reentry_preserves_exemption(self):
        old = self.start([gate.LOCKF, "-k", str(self.lock), *self.command("old")])
        self.started("old", old)
        nested = self.start(self.admission(self.legacy_entry(self.command("nested")), memory_only=True))
        self.started("nested", nested)
        self.release("nested", nested)
        self.release("old", old)

    def test_status_identifies_legacy_holder_and_ticket_reason(self):
        old = self.start([gate.LOCKF, "-k", str(self.lock), *self.command("old")])
        self.started("old", old)
        waiter = self.job("waiter")
        self.waiting(waiter, "waiter")
        time.sleep(.2)
        status = subprocess.check_output([sys.executable, "-B", str(self.admit), "status"], env=self.env, text=True)
        self.assertIn(f"PID {old.pid}", status)
        self.assertIn(f"pid {waiter.pid}", status)
        self.assertIn("旧入口独占构建锁", status)
        self.release("old", old)
        self.started("waiter", waiter)
        self.release("waiter", waiter)

    def test_daemon_cannot_keep_shared_lock_after_command_finishes(self):
        daemon = self.command("daemon")
        command = [sys.executable, "-c", "import subprocess,sys; subprocess.Popen(sys.argv[1:], start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)", *daemon]
        parent = self.start(self.admission(command))
        parent.communicate(timeout=5)
        self.assertEqual(parent.returncode, 0)
        self.started("daemon")
        self.assertEqual(subprocess.run([gate.LOCKF, "-k", "-t", "0", str(self.lock), "/usr/bin/true"]).returncode, 0)
        (self.root / "daemon.release").touch()

    def test_flock_and_lockf_fd_is_not_inherited(self):
        with self.lock.open("a+") as handle:
            fcntl.flock(handle, fcntl.LOCK_SH)
            self.assertNotEqual(subprocess.run([gate.LOCKF, "-k", "-t", "0", str(self.lock), "/usr/bin/true"]).returncode, 0)
            detached = self.start(self.command("daemon"))
            self.started("daemon", detached)
        self.assertEqual(subprocess.run([gate.LOCKF, "-k", "-t", "0", str(self.lock), "/usr/bin/true"]).returncode, 0)
        self.release("daemon", detached)


if __name__ == "__main__":
    unittest.main()
