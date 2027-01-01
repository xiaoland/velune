"""Exercise the target-side launcher with synthetic homes and real subprocesses."""
import base64
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest

HELPER = Path(__file__).resolve().parents[1] / "src/management/session_home.py"


@unittest.skipUnless(os.name == "posix", "requires process groups and POSIX directory locks")
class ExecutionHome(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / "native"
        self.source.mkdir()
        self.pool = self.root / "projection"

    def launch(self, script, name="guard", kind="codex-0.166"):
        plan = json.dumps({
            "projection": str(self.pool), "kind": kind, "source": str(self.source),
            "args": [], "extra": [], "instructions": [], "hooks": {},
            "files": [[f"rules/{name}.rules", base64.b64encode(name.encode()).decode(), False]],
        }).encode()
        child = subprocess.Popen(
            [sys.executable, "-I", "-S", "-c", HELPER.read_text(), sys.executable,
             "-I", "-c", 'import os,sys,json\nfrom pathlib import Path\n'
             'home=Path(os.environ["CODEX_HOME"])\n' + script],
            env={**os.environ, "HOME": str(self.root), "CODEX_HOME": str(self.source)},
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True)
        def close():
            if child.poll() is None:
                child.kill()
            child.communicate(timeout=5)
        self.addCleanup(close)
        child.stdin.write(len(plan).to_bytes(8, "big") + plan + b"first rpc\n")
        child.stdin.flush()
        return child

    def test_concurrent_same_identity_and_native_paths_when_supported(self):
        (self.source / "rules").mkdir()
        (self.source / "rules/existing").write_text("base")
        script = '''
assert sys.stdin.readline() == "first rpc\\n"
assert (home/"rules/existing").read_text() == "base"
print(json.dumps([str(home),os.getuid(),os.getgid(),sorted(os.listdir(home/"rules"))]),flush=True)
sys.stdin.read()
'''
        first = self.launch(script)
        second = self.launch(script, "other")
        for child, rule in [(first, "guard"), (second, "other")]:
            path, uid, gid, files = json.loads(child.stdout.readline())
            self.assertEqual((uid, gid), (os.getuid(), os.getgid()))
            self.assertEqual(files, ["existing", rule + ".rules"])
            if os.getenv("VELUNE_TEST_REQUIRE_MOUNTS"):
                self.assertEqual(Path(path), self.source)
        self.assertEqual(os.listdir(self.source / "rules"), ["existing"])
        for child in [first, second]:
            child.communicate(timeout=5)
            self.assertEqual(child.returncode, 0)

    def test_first_claude_session_publishes_activity_in_the_identity_directory(self):
        child = self.launch("""
view=Path(os.environ["CLAUDE_CONFIG_DIR"])
assert (view/"rules/guard.rules").exists()
(view/"sessions"/f"{os.getpid()}.json").write_text("busy")
print(os.getpid(),flush=True)
sys.stdin.read()
""", kind="claude-code-2.1")
        pid = int(child.stdout.readline())
        self.assertEqual((self.source / "sessions" / f"{pid}.json").read_text(), "busy")
        child.communicate(timeout=5)
        self.assertEqual(child.returncode, 0)
        self.assertFalse((self.source / "rules").exists())
        self.assertFalse(list(self.pool.rglob("guard.rules")))

    def test_agent_crash_releases_files_and_keeps_rollouts(self):
        child = self.launch('''
(home/"sessions/record").write_text("turn")
print(home,flush=True)
os._exit(19)
''')
        view = Path(child.stdout.readline().decode().strip())
        self.assertEqual(child.wait(timeout=5), 19)
        self.assertFalse((view / "rules").exists())
        self.assertEqual((view / "sessions/record").read_text(), "turn")
        self.assertEqual((self.source / "sessions/record").read_text(), "turn")

    def test_killed_wrapper_does_not_reap_live_agent_or_keep_stale_config(self):
        child = self.launch('''
print(home,flush=True)
sys.stdin.read()
assert (home/"rules/guard.rules").is_file()
print("done")
''')
        view = Path(child.stdout.readline().decode().strip())
        child.kill()
        child.wait(timeout=5)
        other = self.launch('assert (home/"rules/other.rules").is_file()', "other")
        self.assertEqual(other.wait(timeout=5), 0)
        self.assertEqual(child.communicate(timeout=5)[0], b"done\n")
        again = self.launch('assert not (home/"rules/guard.rules").exists()', "next")
        self.assertEqual(again.wait(timeout=5), 0)
        self.assertFalse((view / "rules").exists())

    def test_stopping_the_group_runs_cleanup_after_the_agent_has_exited(self):
        child = self.launch("""
import signal
def stopping(*_):
    assert (home/"rules/guard.rules").read_text()=="guard"
    print("read during shutdown",flush=True)
    sys.exit(0)
signal.signal(signal.SIGTERM,stopping)
print(home,flush=True)
signal.pause()
""")
        view = Path(child.stdout.readline().decode().strip())
        os.killpg(child.pid, signal.SIGTERM)
        self.assertEqual(child.communicate(timeout=5)[0], b"read during shutdown\n")
        self.assertEqual(child.returncode, 0)
        self.assertFalse((view / "rules").exists())

    def test_atomic_refresh_is_scoped_to_the_original_identity(self):
        native = self.source / "auth.json"
        native.write_text('{"tokens":{"access_token":"old","account_id":"A"}}')
        for account in ("B", "A"):
            child = self.launch("""
values=dict(access_token="fresh",account_id=%r)
(home/"fresh").write_text(json.dumps(dict(tokens=values)))
os.replace(home/"fresh",home/"auth.json")
(home/"config.toml").write_text("local=true")
""" % account)
            self.assertEqual(child.wait(timeout=5), 0)
            self.assertFalse((self.source / "config.toml").exists())
            tokens = json.loads(native.read_text())["tokens"]
            self.assertEqual(tokens["account_id"], "A")
            self.assertEqual(tokens["access_token"], "fresh" if account == "A" else "old")
        self.assertEqual(native.stat().st_mode & 0o777, 0o600)

    def test_logout_wins_over_atomic_refresh(self):
        native = self.source / "auth.json"
        native.write_text('{"tokens":{"access_token":"old"}}')
        child = self.launch('''
(home/"fresh").write_text('{"tokens":{"access_token":"new"}}')
os.replace(home/"fresh",home/"auth.json")
print(home,flush=True)
sys.stdin.read()
''')
        view = Path(child.stdout.readline().decode().strip())
        native.unlink()
        child.communicate(timeout=5)
        self.assertEqual(child.returncode, 0)
        self.assertFalse(native.exists())
        self.assertFalse((view / "auth.json").exists())


if __name__ == "__main__":
    unittest.main()
