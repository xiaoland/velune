import base64
import json
import os
from pathlib import Path
import runpy
import select
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch


def setUpModule():
    global BOOTSTRAP
    entry = Path(__file__).resolve().parents[1] / "resources" / "remote_bootstrap.py"
    directory = tempfile.TemporaryDirectory()
    unittest.addModuleCleanup(directory.cleanup)
    BOOTSTRAP = Path(directory.name) / entry.name
    BOOTSTRAP.write_bytes(runpy.run_path(str(entry))["program"]())


class ExecutablePreparationTests(unittest.TestCase):
    def test_guest_health_distinguishes_missing_from_inaccessible_pinned_path(self):
        launch = Path(__file__).resolve().parents[1] / "resources" / "remote_bootstrap" / "launch.py"
        observe = runpy.run_path(str(launch))["observe_executable_health"]
        request = {
            "environment": {}, "cwd": None,
            "health": {
                "entries": {"binary": {"path": "/guest/bin/claude", "command": None, "script": False}},
                "resolution_ms": 2000,
            },
        }
        for error, expected in [(FileNotFoundError, "missing"),
                                (PermissionError, "not_executable")]:
            with self.subTest(error=error), patch("os.stat", side_effect=error):
                self.assertEqual(observe(request)["missing"], {"binary": expected})

    def test_node_replacement_at_same_path_is_confirmed_once(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            node = root / "node"
            marker = root / "checks"

            def install(version):
                incoming = root / "incoming"
                incoming.write_text(f'#!/bin/sh\nprintf . >> "{marker}"\nprintf "{version}\\n"\n')
                incoming.chmod(0o755)
                incoming.replace(node)

            def prepare(observed=None, cwd=root):
                request = {"operation": "prepare_executables", "cwd": str(cwd),
                           "environment": {"PATH": directory}, "commands": ["node"],
                           "references": {}, "confirm_node": True, "observed_node": observed}
                payload = json.dumps(request).encode()
                result = subprocess.run(
                    [sys.executable, "-B", str(BOOTSTRAP)],
                    input=f"{len(payload)}\n".encode() + payload, capture_output=True, check=True, timeout=5,
                )
                return json.loads(result.stdout)

            install("v24.0.0")
            self.assertFalse(prepare(cwd=root / "missing")["directory_available"])
            self.assertFalse(marker.exists())
            first = prepare()
            self.assertEqual(first["node_version"], "v24.0.0\n")
            stamp = first["files"]["node"]
            self.assertIsNone(prepare(stamp)["node_version"])
            self.assertEqual(marker.read_bytes(), b".")
            install("v25.0.0")
            replaced = prepare(stamp)
            self.assertEqual(replaced["node_version"], "v25.0.0\n")
            new_stamp = replaced["files"]["node"]
            self.assertEqual(stamp["path"], new_stamp["path"])
            self.assertNotEqual(stamp["inode"], new_stamp["inode"])
            self.assertIsNone(prepare(new_stamp)["node_version"])
            self.assertEqual(marker.read_bytes(), b"..")


class DetachedBootstrapTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.resource_dir = Path(self.directory.name) / ("resource-" + "a" * 110)
        self.resource_dir.mkdir()
        self.record = self.resource_dir / "velune-detached" / "turn"
        self.processes = []
        self.addCleanup(self.clean_processes)
        self.guest_id = None

    def clean_processes(self):
        if self.guest_id is not None:
            current, _ = self.operation("terminate_detached")
            current.wait(timeout=5)
        for process in self.processes:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=5)
            process.stdout.close()
            process.stdin.close()
            process.stderr.close()

    def operation(self, operation, opener=None, **arguments):
        request = {
            "operation": operation, "id": "turn", "session_id": "session",
            "generation": "1", "resource_dir": str(self.resource_dir),
        }
        if self.guest_id is not None:
            request["guest_id"] = self.guest_id
        request.update(arguments)
        payload = json.dumps(request).encode("utf-8")
        command = [sys.executable, "-B"]
        if opener is None:
            command.append(str(BOOTSTRAP))
        else:
            command.extend(["-c", opener, str(BOOTSTRAP)])
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, bufsize=0)
        self.processes.append(process)
        process.stdin.write(str(len(payload)).encode("ascii") + b"\n" + payload)
        process.stdin.flush()
        return process, self.record_from(process)

    def launch(self, script, **arguments):
        child, status = self.operation("launch_detached", argv=[sys.executable, "-u", "-c", script],
                                       cwd=str(self.directory.name), environment={}, **arguments)
        self.assertEqual(status["status"], "running")
        self.assertTrue(status["owned"])
        self.guest_id = status["guest_id"]
        return child

    def record_from(self, process):
        self.assertTrue(select.select([process.stdout], [], [], 5)[0], "missing protocol record")
        line = process.stdout.readline()
        if not line:
            self.fail("unexpected EOF: " + process.stderr.read().decode("utf-8"))
        return json.loads(line)

    def frame(self, process):
        frame = self.record_from(process)
        return frame["cursor"], frame["stream"], base64.b64decode(frame["data"])

    def send(self, process, data):
        process.stdin.write(data)
        process.stdin.flush()

    def wait_until(self, predicate):
        deadline = time.monotonic() + 5
        while not predicate():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)

    def test_detach_replays_input_and_pending_approval_without_relaunch(self):
        initial = self.launch("""
import os, sys
print(os.getcwd())
prompt = sys.stdin.readline()
print('{"type":"control_request","request_id":"approval"}')
answer = sys.stdin.readline()
print(prompt.strip() + ':' + answer.strip())
print('diagnostic', file=sys.stderr)
""", idle_timeout_seconds=0.4)
        self.assertEqual(stat.S_IMODE(self.record.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE((self.record / "meta.json").stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE((self.record / "sock").stat().st_mode), 0o600)
        cursor, stream, cwd = self.frame(initial)
        self.assertEqual((stream, cwd.strip().decode()), ("stdout", os.path.realpath(self.directory.name)))
        self.send(initial, b'{"prompt":1}\n')
        self.assertEqual(self.frame(initial), (cursor + 1, "stdin", b'{"prompt":1}\n'))
        self.assertEqual(self.frame(initial), (cursor + 2, "stdout", b'{"type":"control_request","request_id":"approval"}\n'))
        self.send(initial, b'{"discarded":')
        initial.stdin.close()
        self.assertEqual(initial.wait(timeout=5), 0)
        time.sleep(0.5)

        wrong, stale = self.operation("terminate_detached", generation="2")
        self.assertEqual(stale["status"], "stale")
        self.assertEqual(wrong.wait(timeout=5), 0)
        wrong, stale = self.operation("attach_detached", guest_id="wrong")
        self.assertEqual(stale["status"], "stale")
        self.assertEqual(wrong.wait(timeout=5), 0)
        reconnect, status = self.operation("attach_detached", cursor=cursor)
        self.assertEqual((status["status"], status["cursor"], status["head"]),
                         ("running", cursor, cursor + 2))
        self.assertEqual(self.frame(reconnect), (cursor + 1, "stdin", b'{"prompt":1}\n'))
        self.assertEqual(self.frame(reconnect), (cursor + 2, "stdout", b'{"type":"control_request","request_id":"approval"}\n'))
        answer = b'{"type":"control_response","response":{"request_id":"approval","approve":true}}\n'
        self.send(reconnect, answer)
        self.assertEqual(self.frame(reconnect), (cursor + 3, "stdin", answer))
        replies = dict(self.frame(reconnect)[1:] for _ in range(2))
        self.assertEqual(replies, {"stdout": b'{"prompt":1}:' + answer,
                                   "stderr": b"diagnostic\n"})
        final = self.record_from(reconnect)
        self.assertEqual((final["status"], final["exit_code"]), ("finished", 0))
        self.assertEqual(reconnect.wait(timeout=5), 0)
        inspect, status = self.operation("inspect_detached")
        self.assertEqual((status["status"], status["head"]), ("finished", final["head"]))
        self.assertEqual(inspect.wait(timeout=5), 0)
        self.assertEqual(status["state"], "exited")
        self.assertEqual(status["pid"], status["pgid"])
        self.assertFalse((self.record / "sock").exists())
        stdout_log = self.record / "stdout.jsonl"
        self.assertEqual(stat.S_IMODE(stdout_log.stat().st_mode), 0o600)
        self.assertEqual(json.loads(stdout_log.read_bytes())["request_id"], "approval")
        offline, status = self.operation("attach_detached", cursor=final["head"] - 1)
        self.assertEqual((status["status"], status["head"]), ("finished", final["head"]))
        self.assertEqual(self.frame(offline)[0], final["head"])
        self.assertEqual(self.record_from(offline), final)
        self.assertEqual(offline.wait(timeout=5), 0)

    def test_killed_supervisor_reclaims_harness_group_and_reports_missing(self):
        process = self.launch("""
import os, subprocess, sys, time
grandchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
print(os.getpid(), os.getppid(), grandchild.pid)
time.sleep(60)
""")
        _, _, data = self.frame(process)
        harness_pid, guard_pid, descendant_pid = map(int, data.split())
        supervisor_pid = int(subprocess.check_output(["ps", "-o", "ppid=", "-p", str(guard_pid)]))
        process.stdin.close()
        self.assertEqual(process.wait(timeout=5), 0)
        os.kill(supervisor_pid, signal.SIGKILL)

        def stopped(pid):
            result = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True)
            return not result.stdout.strip() or result.stdout.strip().startswith(b"Z")

        self.wait_until(lambda: stopped(harness_pid) and stopped(descendant_pid))
        inspect, status = self.operation("inspect_detached")
        self.assertEqual(status["status"], "missing")
        self.assertEqual(inspect.wait(timeout=5), 0)
        self.assertFalse(self.record.exists())

    def test_terminate_reclaims_group_and_prunes_other_finished_generations(self):
        program = """
import os, subprocess, sys, time
descendant = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
print(os.getpid(), descendant.pid)
time.sleep(60)
"""
        process = self.launch(program)
        _, _, pids = self.frame(process)
        harness, descendant = map(int, pids.split())
        meta = json.loads((self.record / "meta.json").read_bytes())
        self.assertEqual(meta["state"], "running")
        self.assertEqual((meta["pid"], meta["pgid"]), (harness, os.getpgid(harness)))

        expired = self.record.with_name("expired")
        expired.mkdir(mode=0o700)
        (expired / "meta.json").write_text(json.dumps(
            dict(meta, handle_id=expired.name, state="exited", exited_at=time.time() - 180)))
        unknown = self.record.with_name("unknown")
        unknown.mkdir(mode=0o700)
        (unknown / "meta.json").write_text("incomplete record")
        terminate, status = self.operation("terminate_detached")
        self.assertEqual((status["status"], status["state"]), ("terminated", "exited"))
        self.assertTrue(status["terminated"])
        self.assertEqual(terminate.wait(timeout=5), 0)
        self.assertFalse(expired.exists())
        self.assertTrue((unknown / "meta.json").exists())
        self.assertFalse((self.record / "sock").exists())
        for pid in (harness, descendant):
            member = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True)
            self.assertTrue(not member.stdout.strip() or member.stdout.strip().startswith(b"Z"))

    def test_idle_and_never_used_processes_expire_only_when_disconnected(self):
        initial = self.launch("import sys; sys.stdin.readline()", idle_timeout_seconds=0.4)
        initial.stdin.close()
        self.assertEqual(initial.wait(timeout=5), 0)
        self.wait_until(lambda: not (self.record / "sock").exists())
        self.guest_id = None
        self.record.rename(self.record.with_name("other-turn"))

        running = self.launch("""
import sys, time
sys.stdin.readline()
print('working')
sys.stdin.readline()
print('{"type":"result"}')
print('{"type":"system","subtype":"session_state_changed","state":"idle"}')
sys.stdin.readline()
""", idle_timeout_seconds=0.4)
        self.send(running, b'{"type":"user","prompt":1}\n')
        self.frame(running)
        cursor, _, _ = self.frame(running)
        running.stdin.close()
        self.assertEqual(running.wait(timeout=5), 0)
        time.sleep(0.6)
        self.assertTrue(self.record.exists())
        reconnect, _ = self.operation("attach_detached", cursor=cursor)
        self.send(reconnect, b'{"release":true}\n')
        self.frame(reconnect)
        output = self.frame(reconnect)[2]
        while b'"state":"idle"' not in output:
            output += self.frame(reconnect)[2]
        self.assertIn(b'{"type":"result"}\n', output)
        reconnect.stdin.close()
        self.assertEqual(reconnect.wait(timeout=5), 0)
        self.wait_until(lambda: not (self.record / "sock").exists())

    def launch_idle_background_terminal(self, status, version="2.1.327"):
        program = """
import json, pathlib, sys, time
def system(subtype, **fields):
    print(json.dumps(dict(type="system", subtype=subtype, **fields)))
request = json.loads(sys.stdin.readline())
print(json.dumps(dict(type="control_response", response=dict(
    request_id=request["request_id"], subtype="success",
    response=dict(session_state="idle", claude_code_version=CLAUDE_VERSION)))))
system("background_tasks_changed", tasks=[dict(task_id="shell", run_id="run")])
system("task_updated", task_id="shell", run_id="run", patch=dict(status=TERMINAL_STATUS))
system("background_tasks_changed", tasks=[])
system("session_state_changed", state="idle")
system("status", marker="terminal observed")
while not pathlib.Path("start-callback").exists():
    time.sleep(0.01)
system("task_notification", task_id="shell", run_id="run", status="completed")
system("session_state_changed", state="running")
print(json.dumps(dict(type="result", origin=dict(kind="task-notification", runId="run"))))
system("session_state_changed", state="idle")
sys.stdin.readline()
"""
        running = self.launch(
            program.replace("TERMINAL_STATUS", repr(status)).replace("CLAUDE_VERSION", repr(version)),
            idle_timeout_seconds=0.2)
        self.send(running, b'{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}\n')
        observed = self.frame(running)[2]
        while b'"marker": "terminal observed"' not in observed:
            observed += self.frame(running)[2]
        running.stdin.close()
        self.assertEqual(running.wait(timeout=5), 0)

    def test_detached_idle_process_waits_for_delayed_task_callback(self):
        self.assert_delayed_task_callback("completed")

    def test_detached_idle_process_waits_for_killed_task_callback(self):
        self.assert_delayed_task_callback("killed")

    def test_detached_idle_process_waits_for_failed_task_callback(self):
        self.assert_delayed_task_callback("failed")

    def assert_delayed_task_callback(self, status):
        self.launch_idle_background_terminal(status)
        time.sleep(1.6)
        self.assertTrue((self.record / "sock").exists(), "the late callback still needs the child")
        Path(self.directory.name, "start-callback").touch()
        self.wait_until(lambda: not (self.record / "sock").exists())
        records = (self.record / "stdout.jsonl").read_text()
        self.assertIn('"runId": "run"', records)

    def test_detached_preserves_scheduled_work_and_retains_exit_reason(self):
        running = self.launch("""
import json, pathlib, sys, time
def emit(**record):
    print(json.dumps(record), flush=True)
request = json.loads(sys.stdin.readline())
emit(type="control_response", response=dict(request_id=request["request_id"],
    subtype="success", response=dict(session_state="idle", claude_code_version="2.1.358",
    work_in_flight=dict(session_crons=1, background_tasks=0))))
while not pathlib.Path("fire").exists():
    time.sleep(0.02)
emit(type="system", subtype="session_state_changed", state="running")
emit(type="system", subtype="task_started", task_id="shell", run_id="run",
    is_backgrounded=True)
emit(type="system", subtype="task_notification", task_id="shell", run_id="run",
    status="killed")
""", idle_timeout_seconds=0.2)
        self.send(running, b'{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}\n')
        self.frame(running)
        self.frame(running)
        running.stdin.close()
        self.assertEqual(running.wait(timeout=5), 0)
        time.sleep(1.6)
        self.assertTrue((self.record / "sock").exists())
        Path(self.directory.name, "fire").touch()
        self.wait_until(lambda: not (self.record / "sock").exists())
        inspection, status = self.operation("inspect_detached")
        self.assertEqual(status["terminal_reason"], "pending_task_notification")
        self.assertEqual(inspection.wait(timeout=5), 0)

    def test_detached_host_stop_receipt_releases_notification(self):
        running = self.launch("""
import json, sys
def emit(**record):
    print(json.dumps(record), flush=True)
request = json.loads(sys.stdin.readline())
emit(type="control_response", response=dict(request_id=request["request_id"],
    subtype="success", response=dict(session_state="idle", claude_code_version="2.1.358")))
emit(type="system", subtype="task_started", task_id="shell", run_id="run",
    is_backgrounded=True)
request = json.loads(sys.stdin.readline())
emit(type="system", subtype="task_notification", task_id="shell", run_id="run", status="stopped")
emit(type="control_response", response=dict(request_id=request["request_id"], subtype="success", response={}))
sys.stdin.readline()
""", idle_timeout_seconds=0.2)
        self.send(running, b'{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}\n')
        observed = self.frame(running)[2]
        while b'"task_started"' not in observed:
            observed += self.frame(running)[2]
        self.send(running, b'{"type":"control_request","request_id":"stop","request":{"subtype":"stop_task","task_id":"shell"}}\n')
        observed = self.frame(running)[2]
        while b'"request_id": "stop", "subtype": "success"' not in observed:
            observed += self.frame(running)[2]
        running.stdin.close()
        self.assertEqual(running.wait(timeout=5), 0)
        self.wait_until(lambda: not (self.record / "sock").exists())

    def test_detached_legacy_version_does_not_wait_for_task_callbacks(self):
        self.launch_idle_background_terminal("completed", version="2.1.326")
        self.wait_until(lambda: not (self.record / "sock").exists())

    def test_detached_reclaims_after_overlapping_task_finishes_without_callback_result(self):
        running = self.launch("""
import json, os, pathlib, sys, time
assert os.environ["CLAUDE_CODE_BG_TASKS_REPORT_RUNNING"] == "0"
def system(subtype, **fields):
    print(json.dumps(dict(type="system", subtype=subtype, **fields)))
request = json.loads(sys.stdin.readline())
print(json.dumps(dict(type="control_response", response=dict(
    request_id=request["request_id"], subtype="success",
    response=dict(session_state="idle", claude_code_version="2.1.327")))))
user = json.loads(sys.stdin.readline())["uuid"]
system("task_started", task_id="task", run_id="run", task_type="local_bash", is_backgrounded=True)
system("session_state_changed", state="running")
while not pathlib.Path("complete-task").exists():
    time.sleep(0.01)
system("task_updated", task_id="task", run_id="run", patch=dict(status="completed"))
system("background_tasks_changed", tasks=[])
while not pathlib.Path("complete-user").exists():
    time.sleep(0.01)
print(json.dumps(dict(type="result", origin=dict(kind="task-notification"),
                      user_message_uuids=[user])))
system("session_state_changed", state="idle")
sys.stdin.readline()
""", idle_timeout_seconds=0.2)
        self.send(running, b'{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}\n')
        self.frame(running)
        self.frame(running)
        self.send(running, b'{"type":"user","uuid":"user"}\n')
        self.frame(running)
        observed = self.frame(running)[2]
        while b'"state": "running"' not in observed:
            observed += self.frame(running)[2]
        running.stdin.close()
        self.assertEqual(running.wait(timeout=5), 0)
        time.sleep(0.3)
        self.assertTrue((self.record / "sock").exists(), "active work must survive disconnect")
        Path(self.directory.name, "complete-task").touch()
        time.sleep(0.3)
        self.assertTrue((self.record / "sock").exists(), "the front turn is still running")
        Path(self.directory.name, "complete-user").touch()
        self.wait_until(lambda: not (self.record / "sock").exists())
        inspection, status = self.operation("inspect_detached")
        self.assertEqual(status["state"], "exited")
        self.assertEqual(inspection.wait(timeout=5), 0)

    def test_finished_supervisor_exits_when_old_client_stops_reading(self):
        short_flush = """
import sys
source = open(sys.argv[1]).read().replace('DETACHED_FLUSH_IDLE_SECONDS = 5',
                                        'DETACHED_FLUSH_IDLE_SECONDS = 0.3')
exec(compile(source, sys.argv[1], 'exec'))
"""
        process = self.launch("""
import os, sys
print(os.getppid())
sys.stdin.readline()
sys.stdout.buffer.write(b'x' * (4 * 1024 * 1024))
sys.stdout.flush()
""", opener=short_flush)
        _, _, data = self.frame(process)
        guard_pid = int(data)
        supervisor_pid = int(subprocess.check_output(["ps", "-o", "ppid=", "-p", str(guard_pid)]))
        self.send(process, b'{"type":"user"}\n')
        self.wait_until(lambda: not (self.record / "sock").exists())

        def supervisor_stopped():
            result = subprocess.run(["ps", "-o", "stat=", "-p", str(supervisor_pid)],
                                    capture_output=True)
            return not result.stdout.strip() or result.stdout.strip().startswith(b"Z")

        self.wait_until(supervisor_stopped)
        inspect, status = self.operation("inspect_detached")
        self.assertEqual((status["state"], status["exit_code"]), ("exited", 0))
        self.assertEqual(inspect.wait(timeout=5), 0)
        self.assertGreater((self.record / "replay.jsonl").stat().st_size, 4 * 1024 * 1024)

    def test_replay_limit_stops_group_with_terminal_reason(self):
        small_replay = """
import sys
source = open(sys.argv[1]).read().replace('DETACHED_REPLAY_BYTES = 192',
                                        'DETACHED_REPLAY_BYTES = 8')
exec(compile(source, sys.argv[1], 'exec'))
"""
        process = self.launch("""
import sys, time
sys.stdin.readline()
sys.stdout.buffer.write(b'x' * (9 * 1024 * 1024))
sys.stdout.flush()
time.sleep(60)
""", opener=small_replay)
        self.send(process, b'{"prompt":1}\n')
        process.stdin.close()
        self.assertEqual(process.wait(timeout=5), 0)

        def finished():
            probe, status = self.operation("inspect_detached")
            self.assertEqual(probe.wait(timeout=5), 0)
            return status["state"] == "exited"

        self.wait_until(finished)
        inspect, status = self.operation("inspect_detached")
        self.assertEqual(inspect.wait(timeout=5), 0)
        self.assertEqual(status["terminal_reason"], "replay_limit")
        self.assertNotEqual(status["exit_code"], 0)
        self.assertFalse((self.record / "sock").exists())


if __name__ == "__main__":
    unittest.main()
