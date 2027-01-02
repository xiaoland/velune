#!/usr/bin/env python3
"""Isolated integration checks for queued build coalescing and early exits."""
import json
import os
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from argparse import Namespace
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bindgen_cache
import build_queue
import build_request
import build_targets
import input_monitor
from admission_eval_fixture import inject_samples

REPO_SCRIPTS = Path(__file__).resolve().parent
LOCKF = "/usr/bin/lockf"

class QueuedBuildFixture(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="velune-queue-check-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        scripts = self.root / "scripts"
        scripts.mkdir()
        for source in REPO_SCRIPTS.glob("*.py"):
            shutil.copy2(source, scripts / source.name)
        inject_samples(scripts)
        admission_bin = scripts / "admission-bin"
        admission_bin.mkdir()
        helper = REPO_SCRIPTS / "admission-bin/mktemp"
        if helper.exists():
            shutil.copy2(helper, admission_bin / "mktemp")
        runtime_installer = scripts / "install-runtime-support.sh"
        runtime_installer.write_text("#!/bin/sh\nexit 0\n")
        runtime_installer.chmod(0o755)
        (scripts / "install-xurl.py").write_text("#!/usr/bin/env python3\nraise SystemExit(0)\n")
        mac = self.root / "app/mac"
        mac.mkdir(parents=True)
        self.swift = mac / "App.swift"
        self.swift.write_text("func initialVersion() {}\n")
        self.output = self.root / "build-output"
        self.output.mkdir()
        self.log = self.output / "fake-build.log"
        self.finish = self.output / "finish-build"
        self.lock = self.root / "agent-build.lock"
        self.fake = self.root / "fake-build.sh"
        self.fake.write_text("""#!/bin/sh
printf 'start\\n' >> "$FAKE_LOG"
while [ ! -f "$FAKE_FINISH" ]; do
  sleep 0.05
done
printf 'done\\n' >> "$FAKE_LOG"
exit "${FAKE_EXIT_CODE:-0}"
""")
        self.fake.chmod(0o755)
        self.entrypoint = self.root / "scripts/build-macos.sh"
        self.entrypoint.write_text("""#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${VELUNE_BUILD_MANAGED:-}" != macos ]]; then
  exec python3 scripts/build-support.py run --platform macos --profile dev --purpose development --reuse-macos-build -- \
    bash scripts/build-macos.sh --profile dev --purpose development
fi
exec ./fake-build.sh
""")
        self.env = {
            **os.environ,
            "VELUNE_BUILD_LOCK_PATH": str(self.lock),
            "VELUNE_ADMISSION_DIR": str(self.root / "admission"),
            "VELUNE_ADMISSION_LOG_DIR": str(self.root / "logs"),
            "VELUNE_ADMISSION_RECORDER": "0",
            "VELUNE_ADMISSION_PRESSURE_CHECK": "0", "VELUNE_BUILD_DISK_RECLAIM": "0", "VELUNE_REMOTE_BUILD_HOST": "local",
            "FAKE_LOG": str(self.log),
            "FAKE_FINISH": str(self.finish),
            "FAKE_TREE_PID": str(self.output / "tree.pid"),
        }
        self.children = []
        self.addCleanup(self.stop_children)

    def stop_children(self):
        for child in self.children:
            if child.poll() is None:
                child.terminate()
        for child in self.children:
            try:
                child.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.communicate(timeout=5)

    def start_build(self, svc_entry=False):
        if svc_entry:
            command = [sys.executable, "-B", str(self.root / "scripts/host_admission.py"),
                       "run", "--cost", "4", "--label", "build-macos", "--",
                       "bash", "scripts/build-macos.sh", "--profile", "dev"]
        else:
            command = [sys.executable, "-B", str(self.root / "scripts/build-support.py"),
                       "run", "--platform", "macos", "--profile", "dev", "--purpose", "development",
                       "--", str(self.fake)]
        child = subprocess.Popen(command, cwd=self.root, env=self.env, start_new_session=True,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(child)
        return child

    def start_host_build(self):
        command = [sys.executable, "-B", str(self.root / "scripts/host_admission.py"),
                   "run", "--", "bash", "scripts/build-macos.sh", "--profile", "dev"]
        child = subprocess.Popen(command, cwd=self.root, env=self.env, start_new_session=True,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(child)
        return child

    def start_lock_owner(self):
        owner = subprocess.Popen([LOCKF, "-k", str(self.lock), "/bin/sh", "-c", "echo ready; read line"],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(owner)
        self.assertTrue(owner.stdout.readline().startswith("ready"))
        return owner

    def release(self, owner):
        owner.stdin.write("\n")
        owner.stdin.flush()
        owner.communicate(timeout=5)

    def request_records(self):
        directory = self.output / "build-state/queue/requests"
        if not directory.is_dir():
            return []
        records = []
        for path in directory.glob("*.json"):
            try:
                records.append(json.loads(path.read_text()))
            except ValueError:
                pass
        return records

    def wait_for_record(self, count=1, launcher=False, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            records = self.request_records()
            if len(records) >= count and (not launcher or all(record.get("launcher") for record in records)):
                return records
            time.sleep(0.05)
        self.fail(f"队列记录未出现：{self.request_records()}")

    def wait_for_file(self, path, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if Path(path).exists():
                return
            time.sleep(0.05)
        self.fail(f"文件未出现：{path}")

    def complete_running_build(self):
        self.wait_for_file(self.log)
        self.finish.write_text("finish")

    def wait_for_merge_output(self, child, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            ready, _, _ = select.select([child.stdout], [], [], 0.2)
            if not ready:
                continue
            line = child.stdout.readline()
            if "合并到" in line:
                return
            if line == "":
                break
        self.fail(f"follower 未确认合并；returncode={child.poll()}")

    def wait_running_record(self, request_id, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for record in self.request_records():
                if record["id"] == request_id and record.get("state") == "running" and record.get("runner"):
                    return record
            time.sleep(0.05)
        self.fail(f"请求未进入 running：{self.request_records()}")

    def use_tree_producer(self):
        self.log.unlink(missing_ok=True)
        (self.output / "tree.pid").unlink(missing_ok=True)
        self.finish.unlink(missing_ok=True)
        self.fake.write_text("""#!/bin/sh
printf 'start\n' >> "$FAKE_LOG"
sleep 1000 &
echo $! > "$FAKE_TREE_PID"
wait
""")
        self.fake.chmod(0o755)

    @staticmethod
    def process_alive(pid):
        try:
            os.kill(pid, 0)
            return True
        except (ProcessLookupError, PermissionError):
            return False

    def test_same_input_waiters_merge_and_run_once(self):
        owner = self.start_lock_owner()
        first = self.start_build()
        self.wait_for_record(launcher=True)
        second = self.start_build()
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline and len(self.request_records()) != 1:
            time.sleep(0.05)
        self.assertEqual(len(self.request_records()), 1)
        self.release(owner)
        self.complete_running_build()
        for child in (first, second):
            _, stderr = child.communicate(timeout=15)
            self.assertEqual(child.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)

    def test_direct_script_admission_also_merges_before_the_global_lock(self):
        owner = self.start_lock_owner()
        first = self.start_host_build()
        second = self.start_host_build()
        self.wait_for_record()
        self.release(owner)
        self.complete_running_build()
        for child in (first, second):
            _, stderr = child.communicate(timeout=15)
            self.assertEqual(child.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)
        records = self.request_records()
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["state"], "done")

    def test_svc_shaped_entry_merges_before_the_global_lock(self):
        owner = self.start_lock_owner()
        first = self.start_build(svc_entry=True)
        self.wait_for_record(launcher=False)
        second = self.start_build(svc_entry=True)
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline and len(self.request_records()) != 1:
            time.sleep(0.05)
        self.assertEqual(len(self.request_records()), 1)
        self.release(owner)
        self.complete_running_build()
        for child in (first, second):
            _, stderr = child.communicate(timeout=15)
            self.assertEqual(child.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)
        records = self.request_records()
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["state"], "done")

    def test_changed_input_supersedes_only_the_queued_request(self):
        owner = self.start_lock_owner()
        old = self.start_build()
        records = self.wait_for_record(launcher=True)
        self.assertEqual(records[0]["state"], "waiting")
        self.swift.write_text("func replacementVersion() {}\n")
        replacement = self.start_build()
        _, old_stderr = old.communicate(timeout=30)
        self.assertEqual(old.returncode, 3, old_stderr)
        self.assertIn("取代", old_stderr)
        self.assertFalse(self.log.exists(), "旧输入在排队中被取代后仍启动了假构建")
        self.release(owner)
        self.complete_running_build()
        _, replacement_stderr = replacement.communicate(timeout=15)
        self.assertEqual(replacement.returncode, 0, replacement_stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)
        states = {record["state"] for record in self.request_records()}
        self.assertIn("stale", states)
        self.assertIn("done", states)

    def test_svc_shaped_stale_request_leaves_the_lock_queue_early(self):
        owner = self.start_lock_owner()
        old = self.start_build(svc_entry=True)
        self.wait_for_record()
        self.swift.write_text("func svcReplacementVersion() {}\n")
        replacement = self.start_build(svc_entry=True)
        _, old_stderr = old.communicate(timeout=30)
        self.assertEqual(old.returncode, 3, old_stderr)
        self.assertIn("取代", old_stderr)
        self.assertFalse(self.log.exists())
        self.release(owner)
        self.complete_running_build()
        _, replacement_stderr = replacement.communicate(timeout=15)
        self.assertEqual(replacement.returncode, 0, replacement_stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)

    def test_merged_follower_cancellation_does_not_cancel_the_owner(self):
        owner = self.start_lock_owner()
        first = self.start_build()
        self.wait_for_record(launcher=True)
        second = self.start_build()
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline and len(self.request_records()) != 1:
            time.sleep(0.05)
        second.send_signal(signal.SIGTERM)
        second.communicate(timeout=5)
        self.assertNotEqual(second.returncode, 0)
        self.release(owner)
        self.complete_running_build()
        _, stderr = first.communicate(timeout=15)
        self.assertEqual(first.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)

    def test_waiting_owner_cancellation_is_recorded_and_does_not_run(self):
        owner = self.start_lock_owner()
        child = self.start_build()
        record = self.wait_for_record(launcher=True)[0]
        child.send_signal(signal.SIGTERM)
        child.communicate(timeout=30)
        self.assertNotEqual(child.returncode, 0)
        self.release(owner)
        time.sleep(0.5)
        self.assertFalse(self.log.exists())
        final = next(item for item in self.request_records() if item["id"] == record["id"])
        self.assertEqual(final["state"], "canceled")

    def test_crashed_holder_does_not_pin_or_rerun_the_queued_request(self):
        owner = self.start_lock_owner()
        crashed = self.start_build()
        self.wait_for_record(launcher=True)
        os.kill(crashed.pid, signal.SIGKILL)
        crashed.wait(timeout=5)
        replacement = self.start_build()
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            records = self.request_records()
            if len(records) >= 2 and any(record.get("state") == "waiting" and record.get("holder") == replacement.pid
                                         for record in records):
                break
            time.sleep(0.05)
        else:
            self.fail(f"崩溃持有者未被替代：{self.request_records()}")
        crashed.communicate(timeout=5)
        self.release(owner)
        self.complete_running_build()
        _, stderr = replacement.communicate(timeout=15)
        self.assertEqual(replacement.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)

    def check_canceling_a_running_build_reaps_the_producer_tree(self, sig):
        self.use_tree_producer()
        child = self.start_build()
        request = self.wait_for_record()[0]
        running = self.wait_running_record(request["id"])
        self.wait_for_file(self.output / "tree.pid")
        tree_pid = int((self.output / "tree.pid").read_text().strip())
        self.assertTrue(self.process_alive(tree_pid))
        os.killpg(running["runner"], sig)
        child.communicate(timeout=10)
        try:
            self.assertFalse(self.process_alive(tree_pid), "取消后 producer 的孙进程仍在运行")
        finally:
            if self.process_alive(tree_pid):
                os.kill(tree_pid, signal.SIGKILL)

    def test_sigterm_running_build_reaps_the_producer_tree(self):
        self.check_canceling_a_running_build_reaps_the_producer_tree(signal.SIGTERM)

    def test_sigint_running_build_reaps_the_producer_tree(self):
        self.check_canceling_a_running_build_reaps_the_producer_tree(signal.SIGINT)

    def test_sigkill_running_build_reaps_the_producer_tree(self):
        self.check_canceling_a_running_build_reaps_the_producer_tree(signal.SIGKILL)

    def test_direct_sigkill_runner_is_cleaned_by_the_remaining_supervisor(self):
        self.use_tree_producer()
        child = self.start_build()
        request = self.wait_for_record()[0]
        running = self.wait_running_record(request["id"])
        self.wait_for_file(self.output / "tree.pid")
        tree_pid = int((self.output / "tree.pid").read_text().strip())
        os.kill(running["runner"], signal.SIGKILL)
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline and child.poll() is None:
            time.sleep(0.05)
        self.assertIsNotNone(child.poll(), "SIGKILL 后 supervising owner 没有退出")
        child.communicate(timeout=5)
        try:
            self.assertFalse(self.process_alive(tree_pid), "runner 被 SIGKILL 后 producer 孙进程仍保留")
        finally:
            if self.process_alive(tree_pid):
                os.kill(tree_pid, signal.SIGKILL)

    def test_producer_exception_path_still_cleans_the_process_tree(self):
        from build_support_fixture import support as build_support

        class FakeChild:
            pid = 99999999

            def poll(self):
                return None

            def wait(self, timeout=None):
                raise RuntimeError("producer wait exploded")

        class FakeWatch:
            changed = []

            def add_callback(self, _callback):
                pass

            def start(self):
                pass

            def stop(self):
                pass

        with patch.object(build_support.subprocess, "Popen", return_value=FakeChild()), \
                patch("process_tree.terminate_process_tree") as terminate, \
                self.assertRaisesRegex(RuntimeError, "exploded"):
            build_support.run_monitored_producer(["true"], dict(os.environ), FakeWatch())
        terminate.assert_called()

    def test_followers_reregister_after_owner_cancellation_and_elect_one_owner(self):
        owner = self.start_lock_owner()
        first = self.start_build()
        self.wait_for_record(launcher=True)
        followers = [self.start_build(), self.start_build()]
        for follower in followers:
            self.wait_for_merge_output(follower)
        self.assertEqual(len(self.request_records()), 1)
        os.killpg(first.pid, signal.SIGTERM)
        first.communicate(timeout=30)
        self.release(owner)
        self.complete_running_build()
        for child in followers:
            _, stderr = child.communicate(timeout=15)
            self.assertEqual(child.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)
        states = [record["state"] for record in self.request_records()]
        self.assertIn("canceled", states)
        self.assertIn("done", states)

    def test_follower_reregisters_after_running_owner_is_killed(self):
        first = self.start_build()
        request = self.wait_for_record()[0]
        running = self.wait_running_record(request["id"])
        self.wait_for_file(self.log)
        second = self.start_build()
        self.wait_for_merge_output(second)
        os.killpg(running["runner"], signal.SIGKILL)
        first.communicate(timeout=10)
        replacement_seen = time.monotonic() + 8
        while time.monotonic() < replacement_seen:
            records = self.request_records()
            replacement = next((record for record in records if record["id"] != request["id"]
                                and record.get("state") in {"waiting", "running"}), None)
            if replacement and replacement.get("state") == "running":
                break
            time.sleep(0.05)
        else:
            self.fail(f"follower 没有重新登记：{self.request_records()}")
        self.finish.write_text("finish")
        _, stderr = second.communicate(timeout=15)
        self.assertEqual(second.returncode, 0, stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 2)
        states = [record["state"] for record in self.request_records()]
        self.assertIn("failed", states)
        self.assertIn("done", states)

    def test_svc_shaped_running_owner_sigkill_is_cleaned_and_follower_reregisters(self):
        self.use_tree_producer()
        first = self.start_build(svc_entry=True)
        request = self.wait_for_record()[0]
        running = self.wait_running_record(request["id"])
        self.wait_for_file(self.output / "tree.pid")
        tree_pid = int((self.output / "tree.pid").read_text().strip())
        second = self.start_build(svc_entry=True)
        self.wait_for_merge_output(second)
        os.kill(running["runner"], signal.SIGKILL)
        first.communicate(timeout=10)
        try:
            self.assertFalse(self.process_alive(tree_pid), "svc 入口 runner 被 SIGKILL 后 producer 孙进程仍保留")
        finally:
            if self.process_alive(tree_pid):
                os.kill(tree_pid, signal.SIGKILL)
        replacement_deadline = time.monotonic() + 8
        while time.monotonic() < replacement_deadline:
            if any(record["id"] != request["id"] and record.get("state") in {"waiting", "running"}
                   for record in self.request_records()):
                break
            time.sleep(0.05)
        else:
            self.fail(f"svc follower 没有重新登记：{self.request_records()}")
        second.terminate()
        second.communicate(timeout=5)

    def test_true_build_failure_is_shared_with_a_receipt_location(self):
        self.env["FAKE_EXIT_CODE"] = "7"
        owner = self.start_lock_owner()
        first = self.start_build()
        self.wait_for_record(launcher=True)
        second = self.start_build()
        self.wait_for_merge_output(second)
        self.assertEqual(len(self.request_records()), 1, self.request_records())
        self.release(owner)
        self.complete_running_build()
        _, first_stderr = first.communicate(timeout=15)
        _, second_stderr = second.communicate(timeout=15)
        self.assertEqual(first.returncode, 7, first_stderr)
        self.assertEqual(second.returncode, 7, second_stderr)
        self.assertEqual(self.log.read_text().splitlines().count("start"), 1)
        self.assertIn("macos-dev-development.json", second_stderr)

    def test_input_change_during_build_stops_before_completion(self):
        child = self.start_build()
        self.wait_for_file(self.log)
        self.swift.write_text("func editedDuringBuild() {}\n")
        _, stderr = child.communicate(timeout=10)
        self.assertEqual(child.returncode, 3, stderr)
        self.assertIn("输入已变化", stderr)
        self.assertNotIn("done", self.log.read_text().splitlines())
        receipt = json.loads((self.output / "build-state/results/macos-dev-development.json").read_text())
        self.assertEqual(receipt["exit_code"], 3)
        final = self.request_records()[0]
        self.assertEqual(final["state"], "failed")
        self.assertEqual(final["reason"], "input-changed-during-build")
        self.assertNotIn("未执行旧输入构建", stderr)

    def test_unaware_lockf_holder_keeps_the_same_lock_order(self):
        self.finish.write_text("finish")
        order = self.output / "order"
        self.env["FAKE_LOG"] = str(order)
        owner = subprocess.Popen([LOCKF, "-k", str(self.lock), "/bin/sh", "-c",
                                  "echo ready; read line; echo owner >> \"$1\"", "owner", str(order)],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(owner)
        self.assertTrue(owner.stdout.readline().startswith("ready"))
        build = self.start_build()
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and not self.request_records():
            time.sleep(0.05)
        time.sleep(1.0)
        lane = self.lock.with_suffix(".lane.lock")
        old_style = subprocess.Popen([LOCKF, "-k", str(lane), LOCKF, "-k", str(self.lock), "/bin/sh", "-c",
                                      "echo old-style >> \"$1\"", "old", str(order)],
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(old_style)
        self.release(owner)
        _, build_stderr = build.communicate(timeout=15)
        old_style.communicate(timeout=10)
        self.assertEqual(build.returncode, 0, build_stderr)
        self.assertEqual(old_style.returncode, 0)
        self.assertIn(order.read_text().splitlines(), (["owner", "start", "done", "old-style"], ["owner", "old-style", "start", "done"]))

    def test_swift_syntax_preflight_fails_before_the_shared_lock(self):
        owner = self.start_lock_owner()
        self.swift.write_text("func broken( {\n")
        child = self.start_build()
        _, stderr = child.communicate(timeout=30)
        self.assertEqual(child.returncode, 1)
        self.assertIn("Swift 语法预检失败", stderr)
        self.assertFalse(self.log.exists())
        self.assertEqual(self.request_records(), [])
        self.release(owner)

    def test_admitted_cargo_gate_does_not_reenter_the_global_lock(self):
        owner = self.start_lock_owner()
        env = {**self.env, "VELUNE_ADMISSION_LEASE": "cargo build bindgen"}
        child = subprocess.Popen([sys.executable, "-B", str(self.root / "scripts/build_gate.py"),
                                  "/bin/echo", "cargo-gate-ok"], cwd=self.root, env=env,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(child)
        stdout, stderr = child.communicate(timeout=5)
        self.assertEqual(child.returncode, 0, stderr)
        self.assertEqual(stdout.strip(), "cargo-gate-ok")
        self.release(owner)

    def test_bindgen_memory_admission_does_not_wait_for_the_global_lock(self):
        owner = self.start_lock_owner()
        generator = self.root / "generator"
        # The real generator receives generate --language cs --library ... --out-dir ...;
        # this double-license-free fixture only needs to prove memory-only admission reaches it.
        generator.write_text("#!/usr/bin/env python3\nimport pathlib,sys\nout=pathlib.Path(sys.argv[sys.argv.index('--out-dir')+1])\nout.mkdir(parents=True,exist_ok=True)\n(out/'Probe.cs').write_text('generated')\n")
        generator.chmod(0o755)
        library = self.root / "library"
        library.write_text("library")
        command = [sys.executable, "-B", str(self.root / "scripts/build-support.py"), "bindgen",
                   "--library", str(library), "--language", "cs", "--generator", str(generator),
                   "--out-dir", str(self.root / "generated")]
        child = subprocess.Popen(command, cwd=self.root, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.children.append(child)
        _, stderr = child.communicate(timeout=10)
        self.assertEqual(child.returncode, 0, stderr)
        self.assertTrue((self.root / "generated/Probe.cs").is_file())
        self.release(owner)


class BindgenCacheChecks(unittest.TestCase):
    def test_verified_hit_reuses_generator_and_corruption_rebuilds(self):
        with tempfile.TemporaryDirectory(prefix="velune-bindgen-cache-") as directory:
            base = Path(directory)
            root = base / "root"
            cache = base / "cache"
            (root / "tools/bindgen/src").mkdir(parents=True)
            (root / "tools/bindgen/Cargo.toml").write_text("[package]\n")
            (root / "tools/bindgen/src/main.rs").write_text("fn main() {}\n")
            for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
                (root / name).write_text(name)
            calls = []

            def fake_build(root_arg, environment):
                calls.append(1)
                binary = Path(root_arg) / "build-output/build-tools/debug" / bindgen_cache.GENERATOR
                binary.parent.mkdir(parents=True, exist_ok=True)
                binary.write_text("generator-v1")
                binary.chmod(0o755)
                return binary

            environment = dict(os.environ)
            destination = root / "dest" / bindgen_cache.GENERATOR
            with patch.object(bindgen_cache, "build_local", side_effect=fake_build):
                first, first_status, key = bindgen_cache.ensure_generator(root, destination, environment, cache)
                self.assertEqual(first_status, "published")
                self.assertEqual(len(calls), 1)
                destination.unlink()
                second, second_status, second_key = bindgen_cache.ensure_generator(root, destination, environment, cache)
                self.assertEqual(second_key, key)
                self.assertEqual(second_status, "hit")
                self.assertEqual(len(calls), 1)
                self.assertEqual(second.read_text(), "generator-v1")
                binary = cache / "entries" / key / bindgen_cache.GENERATOR
                binary.write_text("corrupted")
                destination.unlink()
                third, third_status, _ = bindgen_cache.ensure_generator(root, destination, environment, cache)
                self.assertEqual(third_status, "published")
                self.assertEqual(len(calls), 2)
                self.assertEqual(third.read_text(), "generator-v1")


    def test_cache_publish_install_and_evict_failures_keep_the_built_generator_usable(self):
        with tempfile.TemporaryDirectory(prefix="velune-bindgen-cache-") as directory:
            base = Path(directory)
            root = base / "root"
            cache = base / "cache"
            (root / "tools/bindgen/src").mkdir(parents=True)
            (root / "tools/bindgen/Cargo.toml").write_text("[package]\n")
            (root / "tools/bindgen/src/main.rs").write_text("fn main() {}\n")
            for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
                (root / name).write_text(name)

            def fake_build(root_arg, _environment):
                binary = Path(root_arg) / "build-output/build-tools/debug" / bindgen_cache.GENERATOR
                binary.parent.mkdir(parents=True, exist_ok=True)
                binary.write_text("generator-v1")
                binary.chmod(0o755)
                return binary

            for failure in ("publish", "install", "evict"):
                with self.subTest(failure=failure):
                    destination = root / "dest" / bindgen_cache.GENERATOR
                    patches = [patch.object(bindgen_cache, "build_local", side_effect=fake_build)]
                    if failure == "publish":
                        patches.append(patch.object(bindgen_cache, "publish", side_effect=OSError("cache full")))
                    elif failure == "install":
                        patches.append(patch.object(bindgen_cache, "install_generator", side_effect=OSError("cache unwritable")))
                    else:
                        patches.append(patch.object(bindgen_cache, "evict_bindgen", side_effect=OSError("cache unwritable")))
                    for active in patches:
                        active.start()
                    try:
                        selected, _status, key = bindgen_cache.ensure_generator(root, destination, dict(os.environ), cache)
                    finally:
                        for active in patches:
                            active.stop()
                    self.assertTrue(Path(selected).is_file())
                    self.assertEqual(Path(selected).read_text(), "generator-v1")
                    self.assertIsNotNone(key)

class BuildRequestChecks(unittest.TestCase):
    def test_launcher_exit_without_a_result_is_owner_loss_but_reported_build_failure_is_not(self):
        self.assertTrue(build_request.owner_loss({"state": "failed", "exit": 1, "reason": "launcher-exited-before-result"}))
        self.assertFalse(build_request.owner_loss({"state": "failed", "exit": 1, "reason": None}))

    def test_owner_loss_with_changed_input_returns_three_instead_of_reregistering(self):
        args = Namespace(platform="macos", profile="dev", purpose="development", android_native_only=False,
                         reuse_macos_build=False, rebuild=False, android_assemble_only=False,
                         ios_sdk=None, ios_native_only=False, command=["true"])
        record = {"id": "old", "state": "canceled", "exit": 130, "reason": "owner-canceled"}
        with patch.object(build_request.macos_preflight, "problem", return_value=None), \
                patch.object(build_request.build_queue, "register", return_value=(record, False)) as register, \
                patch.object(build_request.build_queue, "wait_result", return_value=record), \
                patch.object(build_request, "managed_snapshot", side_effect=[{}, {"changed": []}]), \
                patch.object(build_request, "snapshot_identity", side_effect=["before", "after"]):
            owner, code = build_request.queue_request_or_report(args, Path("."), Path("queue"))
        self.assertIsNone(owner)
        self.assertEqual(code, 3)
        register.assert_called_once()


class ProcessIdentityChecks(unittest.TestCase):
    def test_process_identity_ignores_session_locale_and_time_zone(self):
        starts = set()
        for overrides in ({"LC_ALL": "C", "TZ": "UTC"}, {"LC_ALL": "ko_KR.UTF-8", "TZ": "Asia/Seoul"},
                          {"LC_ALL": "zh_CN.UTF-8", "TZ": "America/New_York"}):
            starts.add(subprocess.check_output(
                [sys.executable, "-B", "-c", "import sys; sys.path.insert(0, sys.argv[1]); "
                 "import process_identity; print(process_identity.start_time(int(sys.argv[2])))",
                 str(REPO_SCRIPTS), str(os.getpid())], env={**os.environ, **overrides}, text=True))
        self.assertEqual(len(starts), 1, starts)

    def test_pid_alive_rejects_a_mismatched_process_start(self):
        self.assertFalse(build_queue.pid_alive(os.getpid(), "not-the-real-start-time"))
        self.assertFalse(build_queue.pid_alive(os.getpid(), None))

    def test_stop_waiting_launcher_does_not_signal_an_unverified_pid(self):
        sleeper = subprocess.Popen(["/bin/sleep", "30"], process_group=0)
        try:
            record = {"launcher": sleeper.pid, "launcher_start": "not-the-real-start-time"}
            with patch("build_queue.os.killpg") as killpg:
                build_queue.stop_waiting_launcher(record)
            killpg.assert_not_called()
        finally:
            os.killpg(sleeper.pid, signal.SIGKILL)
            sleeper.wait(timeout=5)


class InputWatchCostChecks(unittest.TestCase):
    def test_metadata_watch_is_throttled(self):
        self.assertGreaterEqual(input_monitor.INPUT_WATCH_INTERVAL_S, 5.0)

    def test_incremental_watch_detects_a_new_input_after_the_baseline_scan(self):
        import build_inputs

        with tempfile.TemporaryDirectory(prefix="velune-watch-check-") as directory:
            root = Path(directory)
            subprocess.run(["git", "init"], cwd=root, stdout=subprocess.DEVNULL, check=True)
            source = root / "app/mac"
            source.mkdir(parents=True)
            (source / "App.swift").write_text("func one() {}\n")
            snapshot = build_inputs.managed_snapshot(root, "macos", "dev", native_only=False)
            watch = input_monitor.InputWatch(root, "macos", snapshot, interval=60)
            self.assertEqual(watch._scan_once(), [])
            (source / "New.swift").write_text("func two() {}\n")
            self.assertIn("app/mac/New.swift", watch._scan_once())
            (source / "App.swift").write_text("func edited() {}\n")
            self.assertIn("app/mac/App.swift", watch._scan_once())


class BuildTargetChecks(unittest.TestCase):
    def namespace(self, platform, profile="dev", **overrides):
        values = {
            "platform": platform, "profile": profile, "purpose": "development",
            "reuse_macos_build": False, "rebuild": False,
            "android_native_only": False, "android_assemble_only": False,
            "ios_sdk": None, "ios_native_only": False,
        }
        values.update(overrides)
        return Namespace(**values)

    def assert_script_matches_run(self, outer, inner_namespace, producer):
        request = build_targets.script_request(outer, REPO_SCRIPTS)
        self.assertIsNotNone(request)
        _root, script_target = request
        run_target = build_targets.run_target(inner_namespace, producer)
        self.assertEqual(script_target, run_target)

    def test_canonical_targets_match_script_reentries(self):
        self.assert_script_matches_run(
            ["bash", "scripts/build-macos.sh", "--profile", "dev"],
            self.namespace("macos", reuse_macos_build=True),
            ["bash", "scripts/build-macos.sh", "--profile", "dev", "--purpose", "development"])
        self.assert_script_matches_run(
            ["bash", "scripts/build-ios.sh", "--profile", "dev"],
            self.namespace("ios", ios_sdk="iphonesimulator"),
            ["bash", "scripts/build-ios.sh", "iphonesimulator", "--profile", "dev", "--"])
        self.assert_script_matches_run(
            ["bash", "scripts/build-android.sh", "--profile", "release", "--assemble-only"],
            self.namespace("android", profile="release", android_assemble_only=True),
            ["bash", "scripts/build-android.sh", "--profile", "release", "--assemble-only"])
        self.assertIn("--isolated-eval", build_targets.android_request(["--profile", "release", "--isolated-eval"])["command"])

    def test_ios_xcode_arguments_remain_part_of_the_target(self):
        request = build_targets.script_request(
            ["bash", "scripts/build-ios.sh", "iphoneos", "--profile", "release", "--", "ARCHS=arm64"], REPO_SCRIPTS)
        self.assertIsNotNone(request)
        target = request[1]
        self.assertEqual(target["ios_sdk"], "iphoneos")
        self.assertEqual(target["command"][-1], "ARCHS=arm64")

    def test_receipt_names_match_the_platform_result_files(self):
        mac = build_targets.macos_request(["--profile", "dev"])
        self.assertEqual(build_targets.receipt_file_name(mac), "macos-dev-development.json")
        android = build_targets.android_request(["--profile", "release", "--assemble-only"])
        self.assertEqual(build_targets.receipt_file_name(android), "android-apk-release.json")
        ios = build_targets.ios_request(["iphoneos", "--profile", "release"])
        self.assertEqual(build_targets.receipt_file_name(ios), "ios-iphoneos-release.json")


if __name__ == "__main__":
    unittest.main()
