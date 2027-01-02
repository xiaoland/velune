#!/usr/bin/env python3

import importlib.util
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

from admission_eval_fixture import inject_samples

SCRIPT = Path(__file__).with_name("host_admission.py")
spec = importlib.util.spec_from_file_location("host_admission", SCRIPT)
admission = importlib.util.module_from_spec(spec)
spec.loader.exec_module(admission)
gate = admission.build_gate
GIB = admission.GIB


def host(available_gib, pressure=1, **extra):
    return {**extra, "available": int(available_gib * GIB), "pressure": pressure, "swap_used": 0, "swapins": 0, "swapouts": 0,
            "compression": 0, "cpu_count": 10, "cpu_ticks": [0, 0, int(time.monotonic() * 100000), 0]}


class HostAdmissionTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.env = patch.dict(os.environ, {"VELUNE_BUILD_LOCK_PATH": str(self.root / "agent-build.lock"),
                                         "VELUNE_ADMISSION_DIR": str(self.root / "state"), "VELUNE_ADMISSION_LOG_DIR": str(self.root / "logs"),
                                         "VELUNE_ADMISSION_RECORDER": "0", "VELUNE_REMOTE_BUILD_HOST": "local", "VELUNE_BUILD_DISK_RECLAIM": "0"})
        self.env.start()
        self.addCleanup(self.env.stop)
        os.environ.pop("VELUNE_ADMISSION_LEASE", None)
        self.state = self.root / "state"
        self.state.mkdir()
        self.scripts = self.root / "scripts"
        self.scripts.mkdir()
        for source in [*SCRIPT.parent.glob("*.py"), SCRIPT.with_name("admit")]:
            shutil.copy2(source, self.scripts / source.name)
        inject_samples(self.scripts)
        self.cli = self.scripts / SCRIPT.name
        for key in ("VELUNE_BUILD_QUEUE_ID", "VELUNE_BUILD_QUEUE_DIR"):
            os.environ.pop(key, None)
        self.real_tree_memory = admission.process_tree_memory
        for attr, value in (("memory", lambda: host(32)), ("process_tree_memory", lambda: {})):
            mock = patch.object(admission, attr, value)
            mock.start()
            self.addCleanup(mock.stop)

    def hold(self, pid, cost):
        (self.state / f"lease-{pid}.json").write_text(json.dumps({"pid": pid, "label": "other", "cost": cost, "cwd": "/", "since": "now"}))

    def test_agents_queue_and_users_do_not(self):
        cage = gate.Process(0, gate.CAGE, gate.CAGE)
        shell = gate.Process(1, "/bin/zsh", "/bin/zsh -lic")
        detached = gate.Process(1, "/bin/zsh", "zsh verify.sh")
        launchd = gate.Process(0, "/sbin/launchd", "/sbin/launchd")
        analyzer = gate.Process(1, "/opt/rust-analyzer", "rust-analyzer")
        # A Cage command queues even when it holds a terminal.
        self.assertTrue(gate.enabled(gate.ancestry({2: shell, 1: cage}, 2), terminal=True))
        # A user's terminal does not queue.
        self.assertFalse(gate.enabled(gate.ancestry({2: shell}, 2), terminal=True))
        # A background script re-parented to launchd has no terminal and queues.
        self.assertTrue(gate.enabled(gate.ancestry({2: detached, 1: launchd}, 2), terminal=False))
        # rust-analyzer checks never queue.
        self.assertFalse(gate.enabled(gate.ancestry({2: shell, 1: analyzer, 0: cage}, 2), terminal=False))
        with patch.object(gate.platform, "system", return_value="Linux"), patch.object(gate, "processes") as ps:
            self.assertFalse(gate.enabled(gate.current_ancestors()))
            ps.assert_not_called()

    def test_lock_operand_must_match_canonical_path(self):
        lock = (self.root / "agent-build.lock").resolve()
        alias = self.root / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        self.assertTrue(gate.locks_path(gate.Process(1, gate.LOCKF, f"{gate.LOCKF} -k {alias / lock.name} true"), lock))
        self.assertFalse(gate.locks_path(gate.Process(1, gate.LOCKF, f"{gate.LOCKF} -k {self.root / 'other'} echo {lock}"), lock))

    def test_report_separates_lock_from_memory_and_reads_old_records(self):
        log = self.root / "logs/admission.jsonl"
        log.parent.mkdir()
        entry = dict(label="build-ios", at=admission.dt.datetime.now().isoformat(), peak_gib=1, waited_s=2)
        log.write_text(json.dumps(entry) + "\n" + json.dumps(dict(entry, gate_s=12)) + "\n")
        with patch.object(admission.disk_footprint, "report", return_value={}), patch("sys.stdout", new_callable=io.StringIO) as out:
            admission.main(["report", "--json"])
        [row] = json.loads(out.getvalue())["admission"]
        self.assertEqual((row["total_wait_s"], row["gate_s"], row["longest_wait_s"]), (16, 12, 14))

    def test_first_gated_lease_waits_for_thrashing_to_stop(self):
        busy = {**host(20, pressure=2), "memory_level": 35, "swap_total": 10 * GIB, "swap_used": 9 * GIB,
                "compression": 0}
        churn = {**busy, "swapins": GIB}
        reads = iter([busy, churn, churn])
        with patch.object(admission, "memory", side_effect=reads), \
                patch.object(admission, "process_tree_memory", return_value={}), \
                patch.object(admission, "RECHECK_SECONDS", 0), patch("sys.stderr") as stderr:
            lease, *_ = admission.admit("solo", 3, self.state, gated=True)
        self.assertTrue(lease.exists())
        self.assertIn("换页", "".join(str(call) for call in stderr.write.call_args_list))

    def test_headroom_counts_growth_still_expected_from_admitted_jobs(self):
        leases = [{"pid": 1, "cost": 4}, {"pid": 2, "cost": 2}]
        trees = {1: 1 * GIB, 2: 3 * GIB}
        room = admission.headroom(leases, host(10), trees)
        self.assertEqual(room, 10 * GIB - 3 * GIB - int(admission.RESERVE))

    def test_alone_is_admitted_even_under_pressure(self):
        with patch.object(admission, "memory", return_value=host(0.5, pressure=4)), patch.object(admission, "process_tree_memory", return_value={}):
            lease, waited, *_ = admission.admit("solo", 8, self.state)
        self.assertTrue(lease.exists())
        self.assertLess(waited, 1)

    def test_waits_for_room_or_normal_pressure_while_others_run(self):
        self.hold(os.getppid(), 4)
        readings = iter([dict(host(20, pressure=2), cpu_ticks=[0, 0, 100, 0]),
                         dict(host(3), cpu_ticks=[0, 0, 200, 0]),
                         dict(host(9, pressure=2), cpu_ticks=[0, 0, 300, 0])])
        with patch.object(admission, "memory", side_effect=lambda: next(readings)), \
                patch.object(admission, "process_tree_memory", return_value={os.getppid(): 4 * GIB}), \
                patch.object(admission, "RECHECK_SECONDS", 0), patch("sys.stderr"):
            lease, *_ = admission.admit("second", 6, self.state)
        self.assertEqual(json.loads(lease.read_text())["label"], "second")

    def test_rates_use_measured_interval_and_ignore_counter_resets(self):
        previous = dict(swapins=100, swapouts=0, compression=0, cpu_ticks=[100, 0, 100, 0])
        sample = dict(swapins=0, swapouts=64 << 20, compression=512 << 20,
                      cpu_ticks=[200, 0, 400, 0], cpu_count=10)
        measured = admission.policy.rates(sample, previous, 4)
        self.assertNotIn("swapins_mib_s", measured)
        self.assertEqual(measured["swapouts_mib_s"], 16)
        self.assertEqual(measured["compression_mib_s"], 128)
        self.assertEqual(measured["idle_cores"], 7.5)
        self.assertEqual(admission.policy.rates(sample, None, 4), {})

    def test_linux_admission_keeps_fifo_and_normal_pressure_rule(self):
        jobs = [dict(id="large", cost=10, arrived=1), dict(id="small", cost=1, arrived=2)]
        active = [dict(pid=1, cost=1)]
        choice, _ = admission.policy.choose(jobs, active, host(4), {}, 2 * GIB, 3,
                                             darwin=False, lock_available=True)
        self.assertIsNone(choice)
        choice, _ = admission.policy.choose(jobs[1:], active, host(4, pressure=2), {}, 2 * GIB, 3,
                                             darwin=False, lock_available=True)
        self.assertIsNone(choice)

    def test_dead_leases_are_dropped(self):
        dead = subprocess.Popen([sys.executable, "-c", "pass"])
        dead.wait()
        self.hold(dead.pid, 50)
        with patch.object(admission, "memory", return_value=host(1, pressure=2)), patch.object(admission, "process_tree_memory", return_value={}):
            lease, *_ = admission.admit("after-crash", 8, self.state)
        self.assertEqual([p.resolve() for p in self.state.glob("lease-*.json")], [lease.resolve()])

    def test_run_logs_wait_and_exit_and_nested_runs_skip_admission(self):
        # Keep the test runner outside the Mac gate and its signal handlers.
        nested = [sys.executable, str(self.cli), "run", "--cost", "99", "--label", "inner",
                  "--", sys.executable, "-c", "raise SystemExit(3)"]
        result = subprocess.run([sys.executable, str(self.cli), "run", "--cost", "1", "--label", "outer",
                                 "--", *nested])
        self.assertEqual(result.returncode, 3)
        [entry] = [json.loads(line) for line in (self.root / "logs/admission.jsonl").read_text().splitlines()]
        self.assertEqual((entry["label"], entry["exit"]), ("outer", 3))
        self.assertTrue({"started_at", "duration_s", "cpu_s", "admission"} <= entry.keys())
        self.assertEqual(list(self.state.glob("lease-*.json")), [])

    @unittest.skipUnless(sys.platform == "darwin", "Mac temp policy")
    def test_child_mktemp_uses_mounted_work_volume(self):
        # The fake mount lives on the same device as the outer test's temp root.
        # Run this suite with TMPDIR on WorkSSD to exercise a real device boundary.
        with tempfile.TemporaryDirectory(dir="/private/tmp") as internal:
            fixture = Path(internal)
            volume = self.root / "WorkSSD"
            volume.mkdir()
            if fixture.stat().st_dev == volume.stat().st_dev:
                self.skipTest("set TMPDIR to a WorkSSD directory to check st_dev")
            command = [sys.executable, "-c", """
import os, pathlib, subprocess, tempfile
root = pathlib.Path(tempfile.gettempdir()).resolve()
assert all(os.environ[key] == str(root) for key in ('TMPDIR', 'TMP', 'TEMP'))
for args in ([], ['-d'], ['-t', 'admit-test']):
    path = pathlib.Path(subprocess.check_output(['mktemp', *args], text=True).strip()).resolve()
    device = path.stat().st_dev
    print(path, device)
    path.rmdir() if path.is_dir() else path.unlink()
    assert path.parent == root and device == root.stat().st_dev
"""]
            with patch.dict(os.environ, {key: internal for key in ("TMPDIR", "TMP", "TEMP")}), \
                 patch.object(gate, "enabled", return_value=False), \
                 patch.object(admission, "WORK_SSD", volume, create=True), \
                 patch.object(admission.os.path, "ismount", side_effect=lambda path: path == volume), \
                 patch.object(admission.subprocess, "Popen", wraps=subprocess.Popen) as launch:
                self.assertEqual(admission.main(["run", "--cost", "1", "--", *command]), 0)
            environment = next(call.kwargs["env"] for call in launch.call_args_list if call.args[0] == command)
            self.assertEqual(Path(environment["TMPDIR"]).stat().st_dev, volume.stat().st_dev, environment["TMPDIR"])
            self.assertEqual(Path(environment["TMPDIR"]), volume / "tmp/velune" / SCRIPT.resolve().parents[1].name)

    @unittest.skipUnless(sys.platform == "darwin", "Mac temp policy")
    def test_unmounted_work_volume_falls_back_without_creating_directories(self):
        volume = self.root / "Volumes" / "WorkSSD"
        volume.parent.mkdir()
        system = Path(subprocess.check_output(
            ["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"], text=True).strip()).resolve()
        with patch.object(admission, "WORK_SSD", volume), patch.object(admission.os.path, "ismount", return_value=False), \
                patch("sys.stderr") as stderr:
            environment = admission.command_environment()
        self.assertEqual(list(volume.parent.iterdir()), [])
        for key in ("TMPDIR", "TMP", "TEMP"):
            self.assertEqual(environment[key], str(system))
        self.assertIn("WorkSSD 未挂载", repr(stderr.write.call_args_list))

    def test_non_builds_exec_before_the_lock_or_memory_queue(self):
        for command in (
            ["rustfmt", "--edition", "2024", "lib.rs"],
            ["/usr/local/bin/cargo", "fmt", "--all", "--check"],
            ["cargo", "+stable", "fmt", "--check"],
            ["cargo", "check", "--help"],
            ["cargo", "+stable", "t", "-h"],
            ["swiftc", "-frontend", "-parse", "A.swift", "B.swift"],
            ["xcrun", "swiftc", "-frontend", "-parse", "file with spaces.swift"],
            ["python3", "-B", str(SCRIPT.with_name("check-client-i18n.py")), "ClientTranslations.test_literal_keys"],
        ):
            with self.subTest(command=command), patch.object(gate, "current_ancestors", side_effect=AssertionError), \
                    patch.object(os, "execvp", side_effect=SystemExit) as direct, self.assertRaises(SystemExit):
                admission.main(["run", "--", *command])
            direct.assert_called_once_with(command[0], command)

    def test_offscreen_check_keeps_memory_admission_and_skips_only_the_build_lock(self):
        script = str(SCRIPT.with_name("check-macos-composer.py"))
        for options, command in (
            ([], ["python3", "-B", script, "file-links", "--offline"]),
            (["--cost", "2", "--label", "check-macos-background-tasks"], ["python3", script, "background"]),
        ):
            with self.subTest(command=command), patch.object(gate, "enabled", return_value=True), \
                    patch.object(admission, "admit", side_effect=RuntimeError("memory")) as memory, \
                    self.assertRaisesRegex(RuntimeError, "memory"):
                admission.main(["run", *options, "--", *command])
            memory.assert_called_once()
            self.assertTrue(memory.call_args.kwargs["gated"])
            self.assertIsNone(memory.call_args.kwargs["shared_lock"])
            if options:
                self.assertEqual(memory.call_args.args[:2], ("check-macos-background-tasks", 2))

    @unittest.skipUnless(sys.platform == "darwin", "Mac interoperability")
    def test_explicit_admit_in_user_terminal_uses_shared_lock(self):
        with patch.object(gate, "enabled", return_value=False), \
                patch.object(admission, "admit", side_effect=RuntimeError("decision")) as admit, \
                self.assertRaisesRegex(RuntimeError, "decision"):
            admission.main(["run", "--cost", "1", "--", "/usr/bin/true"])
        self.assertEqual(admit.call_args.kwargs["shared_lock"], gate.lock_path())

    def test_foreign_checks_and_custom_app_still_use_build_lock(self):
        script = SCRIPT.with_name("check-macos-composer.py")
        for command in (
            ["python3", str(script), "editor", "--app", "/other.app"],
            ["python3", str(script), "editor", "--ap=/other.app"],
            ["python3", str(self.root / script.name), "editor"],
            ["python3", "-c", str(script)],
            ["python3", str(self.root / "macos-preview.py")],
            ["cargo", "test", "--locked"],
            ["agent-build", "python3", str(script), "editor"],
        ):
            with self.subTest(command=command), patch.object(gate, "enabled", return_value=True), \
                    patch.object(admission, "admit", side_effect=RuntimeError("build lock")) as memory, \
                    self.assertRaisesRegex(RuntimeError, "build lock"):
                admission.main(["run", "--", *command])
            self.assertEqual(memory.call_args.kwargs["shared_lock"], gate.lock_path())

    def test_mac_preview_delegates_admission_to_each_compilation(self):
        script = str(SCRIPT.with_name("macos-preview.py"))
        for command in (["python3", script], ["python3", "-B", script, "--watch"]):
            self.assertEqual(admission.direct_command(command), command)
        self.assertIsNone(admission.direct_command(["xcrun", "swiftc", "-o", "render", "preview.swift"]))

    def test_svc_mac_build_checks_reuse_before_waiting_for_memory(self):
        # A label on this task once bypassed preflight, so verified app hits and remote queues waited inside admission.
        task = json.loads((SCRIPT.parent.parent / "svc.json").read_text())["tasks"]["build-macos"]
        command = task["argv"][task["argv"].index("--") + 1:]
        with patch.dict(os.environ), patch.object(os, "execvp", side_effect=SystemExit) as direct, \
                patch.object(gate, "agent_build_banned", return_value=True) as banned, \
                patch.object(admission, "admit", side_effect=RuntimeError("queued too early")):
            os.environ.pop("VELUNE_ADMISSION_LEASE", None)
            self.assertEqual(admission.main(task["argv"][2:]), gate.BANNED)
            direct.assert_not_called()
            banned.return_value = False
            with self.assertRaises(SystemExit):
                admission.main(task["argv"][2:])
        direct.assert_called_once_with("bash", [*command, "--admit"])

    def test_admit_leaves_mac_preflight_to_the_project_build_script(self):
        script = str(SCRIPT.with_name("build-macos.sh"))
        for command in ([script], ["bash", script, "--profile", "dev"]):
            self.assertEqual(admission.direct_command(command), [*command, "--admit"])

    def test_remote_android_bypasses_both_mac_admission_stages(self):
        script = str(SCRIPT.with_name("build-android.sh"))
        command = ["bash", script, "--profile", "release"]
        settings = {"VELUNE_REMOTE_BUILD_HOST": "builder.example"}
        with patch.dict(os.environ, settings), patch.object(admission, "command_environment", return_value=settings), \
                patch.object(admission, "register_velune_build", return_value=(None, None)), \
                patch("remote_build.check_connection"), \
                patch.object(gate, "current_ancestors", side_effect=AssertionError("unexpected build lock")), \
                patch.object(admission, "admit", side_effect=AssertionError("unexpected memory lease")), \
                patch.object(os, "execvpe", side_effect=SystemExit) as direct, self.assertRaises(SystemExit):
            admission.main(["run", "--cost", "4", "--label", "build-android", "--", *command])
        direct.assert_called_once_with("bash", command, settings)

    def test_unreachable_remote_android_does_not_run_on_the_mac(self):
        import remote_build

        script = str(SCRIPT.with_name("build-android.sh"))
        hosts = "primary.example,overflow.example"
        with patch.dict(os.environ, {"VELUNE_REMOTE_BUILD_HOST": hosts}), \
                patch.object(admission, "register_velune_build", return_value=(None, None)), \
                patch("remote_build.check_connection", side_effect=remote_build.HostUnreachable("down")) as probe, \
                patch("sys.stderr", new_callable=io.StringIO) as stderr, \
                patch.object(gate, "current_ancestors", side_effect=AssertionError("mac path")):
            self.assertEqual(admission.main(["run", "--cost", "4", "--label", "build-android", "--",
                                             "bash", script, "--profile", "dev"]), 1)
        self.assertIn("不可达", stderr.getvalue())
        self.assertEqual([call.args[0] for call in probe.call_args_list], hosts.split(","))

    @unittest.skipUnless(sys.platform == "darwin", "the ban guards the Mac")
    def test_ban_stops_agents_but_not_the_users_reinstall_or_a_lifted_ban(self):
        home = self.root / "home"
        flag = home / ".config/velune/no-local-build"
        flag.parent.mkdir(parents=True)
        flag.touch()
        caller = f"import subprocess, sys; sys.exit(subprocess.run([sys.executable, {str(SCRIPT.with_name('local-build-ban'))!r}]).returncode)"
        agent, reinstall = self.root / "Cage.app/agent.py", self.root / "host_admission.py"
        agent.parent.mkdir()
        for script in (agent, reinstall):
            script.write_text(caller)

        def ask(*command):
            return subprocess.run([sys.executable, *map(str, command)], env={**os.environ, "HOME": str(home)},
                                  capture_output=True).returncode

        self.assertEqual(ask(agent), gate.BANNED)
        self.assertEqual(ask(reinstall, "run", "--user-priority"), 0)
        flag.unlink()
        self.assertEqual(ask(agent), 0)

    def test_banned_builds_never_queue_and_remote_builds_never_ask(self):
        remote = ["ssh", "cargo"]
        with patch.object(gate, "agent_build_banned", return_value=True) as banned, \
                patch.object(admission, "register_velune_build", side_effect=AssertionError("queued")), \
                patch.object(os, "execvpe", side_effect=SystemExit("remote")), \
                patch("remote_cargo.remote_command", side_effect=[None, None, remote]):
            for options in ((), ("--label", "build-ios", "--cost", "4")):
                self.assertEqual(admission.main(["run", *options, "--", "cargo", "build"]), gate.BANNED)
            self.assertEqual(banned.call_count, 2)
            with self.assertRaisesRegex(SystemExit, "remote"):
                admission.main(["run", "--", "cargo", "test"])
            self.assertEqual(banned.call_count, 2)

    def test_builds_and_ambiguous_commands_remain_gated(self):
        for command in (
            ["cargo", "check"], ["cargo", "test", "--", "fmt"], ["cargo", "+stable", "build"],
            ["cargo", "test", "--", "--help"], ["cargo", "run", "--bin", "app", "--", "-h"],
            ["cargo", "custom-command", "--help"],
            ["xcrun", "swiftc", "-frontend", "-typecheck", "A.swift"],
            ["swiftc", "-frontend", "-parse", "-emit-object", "A.swift"],
            ["swiftc", "-frontend", "-parse", "@args.swift"], ["swiftc", "-parse-as-library", "A.swift"],
            ["python3", str(self.root / "check-client-i18n.py")],
            ["bash", str(self.root / "build-macos.sh")],
            ["bash", str(SCRIPT.with_name("build-macos.sh")), "--profile", "release"],
        ):
            with self.subTest(command=command):
                self.assertIsNone(admission.direct_command(command))
        for options in (["--cost", "2"], ["--label", "custom"]):
            with patch.object(gate, "current_ancestors", side_effect=RuntimeError("admitting")), \
                    patch.object(os, "execvp") as direct, self.assertRaisesRegex(RuntimeError, "admitting"):
                admission.main(["run", *options, "--", "cargo", "fmt"])
            direct.assert_not_called()

    def test_admit_shim_runs_without_options(self):
        result = subprocess.run([str(self.scripts / "admit"), sys.executable, "-c", "print('ran')"], capture_output=True, text=True,
                                env={**os.environ, "VELUNE_ADMISSION_LEASE": ""})
        self.assertEqual(result.stdout.strip(), "ran")

    def test_stopping_the_wrapper_stops_grandchildren(self):
        marker = self.root / "grandchild.pid"
        script = f"import subprocess,sys,time; p=subprocess.Popen([sys.executable,'-c','import time; time.sleep(60)']); open({str(marker)!r},'w').write(str(p.pid)); time.sleep(60)"
        wrapper = subprocess.Popen([sys.executable, str(self.cli), "run", "--cost", "1", "--", sys.executable, "-c", script])
        deadline = time.time() + 10
        while not marker.exists() or not marker.read_text():
            self.assertLess(time.time(), deadline)
            time.sleep(0.05)
        wrapper.terminate()
        wrapper.wait(timeout=10)
        grandchild = int(marker.read_text())
        for _ in range(100):
            if not admission.alive(grandchild) and not list(self.state.glob("lease-*.json")):
                break
            time.sleep(0.05)
        self.assertFalse(admission.alive(grandchild))
        self.assertEqual(list(self.state.glob("lease-*.json")), [])

    def test_waiters_are_admitted_in_arrival_order(self):
        policy = admission.policy
        jobs = [dict(id=str(i), pid=i, cost=1, arrived=i, gated=True) for i in (1, 2)]
        selected, _ = policy.choose(jobs, [], host(20), {}, 18 * GIB, 3,
                                    darwin=True, lock_available=True)
        self.assertEqual(selected, "1")

    def test_agent_build_does_not_swap_while_the_user_is_typing(self):
        # Jan 1: a lone 3-4 GiB build was always admitted with 2.6 GiB available, and a third of build time was swapping.
        policy = admission.policy
        big = dict(id="big", pid=1, cost=3.4, arrived=0, gated=True)
        small = dict(id="small", pid=2, cost=0.5, arrived=1, gated=True)

        def choose(jobs, available, idle):
            return policy.choose(jobs, [], host(available, user_idle_s=idle), {}, 0, 5000, darwin=True, lock_available=True)[0]

        self.assertIsNone(choose([big], 2.7, 3))
        self.assertEqual(choose([big, small], 2.7, 3), "small")
        self.assertEqual(choose([big], 4, 3), "big")
        self.assertEqual(choose([big], 2.7, 600), "big")
        self.assertEqual(choose([dict(big, priority=True)], 2.7, 3), "big")
        self.assertEqual(choose([dict(big, gated=False)], 2.7, 3), "big")

    def test_cost_follows_measured_footprints_and_ignores_rss_records(self):
        log = self.root / "logs/admission.jsonl"
        log.parent.mkdir()
        rss = [{"label": "cargo test x", "peak_gib": 0.1}] * 5
        footprints = [{"label": "cargo test x", "footprint_gib": peak, "exit": 0} for peak in (1.2, 0.2, 1.4)]
        failed = [{"label": "cargo test x", "footprint_gib": 0.1, "exit": 1}] * 5
        log.write_text("".join(json.dumps(entry) + "\n" for entry in rss + footprints + failed))
        self.assertEqual(admission.observed_peak("cargo test x"), 1.2)
        self.assertIsNone(admission.observed_peak("never measured"))

    def test_tree_memory_prefers_footprint_over_rss(self):
        # Use synthetic ps rows, and simulate a subprocess with a footprint
        # much larger than its RSS because the rest is compressed/swapped.
        function = self.real_tree_memory
        rows = subprocess.CompletedProcess([], 0, "10 1 100\n11 10 200\n", "")
        with patch.object(admission, "footprint_reader", return_value=lambda pid: 7 * GIB if pid == 11 else None), \
                patch.object(admission.subprocess, "run", return_value=rows):
            trees = function()
        self.assertEqual(trees[11], 7 * GIB)
        self.assertEqual(trees[10], 7 * GIB + 100 * 1024)


if __name__ == "__main__":
    unittest.main()
