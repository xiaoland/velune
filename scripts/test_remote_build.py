import argparse
import io
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import host_admission

# macOS puts the default temporary directory behind the /var symlink, which the lock checks reject.
tempfile.tempdir = os.path.realpath(tempfile.gettempdir())


class RemoteBuildTests(unittest.TestCase):
    def test_managed_builds_enter_the_gate_under_xcode_python(self):
        # Xcode script phases run its Python 3.9, which has no tomllib, and every gated Cargo call imports this.
        import importlib
        import sys

        with patch.dict(sys.modules, {"tomllib": None}), patch.dict(os.environ, {"VELUNE_BUILD_MANAGED": "ios"}):
            sys.modules.pop("remote_cargo", None)
            self.assertIsNone(importlib.import_module("remote_cargo").remote_command(["cargo", "build"]))

    def test_pool_prefers_the_first_idle_host_and_queues_when_all_busy(self):
        import remote_build

        first, second = "primary.example", "overflow.example"
        busy = {first: False, second: False}
        with patch.dict(os.environ, {remote_build.SETTING: f"{first}, {second}"}), \
                patch.object(remote_build, "check_connection", side_effect=lambda host, _free: busy[host]):
            self.assertEqual(remote_build.reachable_host(), first)
            self.assertEqual(remote_build.reachable_host(), first)
            busy[first] = True
            self.assertEqual(remote_build.reachable_host(), second)
            busy[second] = True
            self.assertEqual(remote_build.reachable_host(), first)

    def test_pool_uses_the_remaining_host_when_the_preferred_host_is_down(self):
        import remote_build

        def probe(host, _free):
            if host == "down.example":
                raise remote_build.HostUnreachable("down")
            return False

        with patch.dict(os.environ, {remote_build.SETTING: "down.example,up.example"}), \
                patch.object(remote_build, "check_connection", side_effect=probe):
            self.assertEqual(remote_build.reachable_host(), "up.example")

    def test_pool_skips_hosts_without_the_space_a_job_needs(self):
        import remote_build

        free = {"small.example": 15, "large.example": 50}

        def probe(host, needed):
            if free[host] < needed:
                raise remote_build.HostFull(f"{host} full")
            return False

        with patch.dict(os.environ, {remote_build.SETTING: "small.example,large.example"}), \
                patch.object(remote_build, "check_connection", side_effect=probe):
            self.assertEqual(remote_build.reachable_host(), "small.example")
            self.assertEqual(remote_build.reachable_host(required_free=20), "large.example")
            with patch.object(remote_build, "worker", return_value=0), self.assertRaises(remote_build.HostFull):
                remote_build.reachable_host(required_free=60)

    def test_reclaim_targets_each_hosts_own_cache(self):
        import remote_build

        hosts = ["primary.example", "overflow.example"]
        with patch.dict(os.environ, {remote_build.SETTING: ",".join(hosts)}), \
                patch.object(remote_build, "local_lock"), \
                patch.object(remote_build, "check_connection"), \
                patch.object(remote_build, "worker", return_value=0) as worker, \
                patch("sys.stdout", new_callable=io.StringIO):
            remote_build.reclaim(Path("/workspace"), apply=True)
        calls = [call.args for call in worker.call_args_list]
        self.assertEqual([(host, operation) for host, operation, _ in calls],
                         [(host, "reclaim") for host in hosts])
        self.assertEqual(len({key for _, _, key in calls}), len(hosts))

    def test_scope_leaves_half_of_a_small_hosts_memory_available(self):
        import remote_build_worker as worker

        gib = 1024 ** 3
        with tempfile.TemporaryDirectory() as runtime, \
                patch.dict(os.environ, {"XDG_RUNTIME_DIR": runtime}), \
                patch.object(worker.shutil, "which", return_value="/usr/bin/systemd-run"):
            Path(runtime, "bus").touch()
            caps = []
            for total in (12, 20):
                with patch.object(Path, "read_text", return_value=f"MemTotal: {total * gib // 1024} kB\n"):
                    command, _ = worker.scoped(["cargo", "test"], {})
                cap = next(arg.split("=")[1] for arg in command if arg.startswith("MemoryMax="))
                caps.append(int(cap[:-1]) * gib if cap.endswith("G") else int(cap))
        self.assertLessEqual(caps[0], 6 * gib)
        self.assertGreater(caps[1], caps[0])

    def test_compilers_fit_under_the_scope_throttling_threshold(self):
        import remote_build_worker as worker

        available = {"MemTotal": 20, "MemAvailable": 16}
        with tempfile.TemporaryDirectory() as runtime, \
                patch.dict(os.environ, {"XDG_RUNTIME_DIR": runtime}), \
                patch.object(worker.shutil, "which", return_value="/usr/bin/systemd-run"), \
                patch.object(os, "sched_getaffinity", return_value=set(range(12)), create=True), \
                patch.object(worker, "memory_bytes", side_effect=lambda key: available[key] * worker.GIB):
            # Without a manager the 8 GiB ceiling still permits four compiler jobs.
            self.assertEqual(worker.parallelism(), 4)
            Path(runtime, "bus").touch()
            command, _ = worker.scoped(["cargo", "test"], {})
            high = int(next(arg.split("=")[1] for arg in command if arg.startswith("MemoryHigh=")))
            self.assertEqual(worker.parallelism() * 2 * worker.GIB, high)
            available["MemAvailable"] = 8
            self.assertEqual(worker.parallelism(), 2)
            available["MemAvailable"] = 3
            self.assertEqual(worker.parallelism(), 1)

    def test_admit_routes_cargo_before_lock_or_memory(self):
        args = argparse.Namespace(command=["cargo", "test", "--workspace"], user_priority=False,
                                  label=None, cost=None, gate_start=None)
        with patch.dict(os.environ, {"VELUNE_REMOTE_BUILD_HOST": "builder.example"}), \
                patch("platform.system", return_value="Darwin"), \
                patch("remote_cargo.configured_target", return_value=False), \
                patch("remote_build.check_connection"), \
                patch.object(host_admission, "command_environment", return_value=dict(os.environ)), \
                patch.object(host_admission.build_gate, "current_ancestors", side_effect=AssertionError("entered Mac gate")), \
                patch.object(host_admission.os, "execvpe", side_effect=SystemExit(0)) as launch:
            with self.assertRaises(SystemExit):
                host_admission.run(args)
        self.assertIn("remote_cargo.py", " ".join(launch.call_args.args[1]))

    def test_cargo_admission_can_import_without_tomllib(self):
        subprocess.run(
            [sys.executable, "-B", "-c", """
import os
import sys
from pathlib import Path

sys.modules["tomllib"] = None
from remote_cargo import configured_target, remote_command

os.environ["VELUNE_BUILD_MANAGED"] = "ios"
assert remote_command(["cargo", "rustc", "--target", "aarch64-apple-ios"]) is None
assert configured_target(Path.cwd(), os.environ)
"""],
            cwd=Path(__file__).resolve().parent, check=True,
        )

    def test_build_support_and_bindgen_run_without_tomllib(self):
        # Xcode script phases call build-support under Python 3.9; the bindgen cache must fall back to a local build.
        subprocess.run(
            [sys.executable, "-B", "-c", """
import importlib.util
import os
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

sys.modules["tomllib"] = None
sys.path.insert(0, os.getcwd())
spec = importlib.util.spec_from_file_location("build_support", "build-support.py")
spec.loader.exec_module(importlib.util.module_from_spec(spec))
import bindgen_cache

with tempfile.TemporaryDirectory() as directory, \\
        patch.object(bindgen_cache, "add_tool_inputs"), \\
        patch.object(bindgen_cache, "macos_native_environment_problem", return_value=None), \\
        patch.object(bindgen_cache, "build_local", return_value=Path("built")):
    result = bindgen_cache.ensure_generator(Path.cwd().parent, Path(directory) / "out", {}, cache=Path(directory) / "cache")
assert result == (Path("built"), "uncached", None), result
"""],
            cwd=Path(__file__).resolve().parent, check=True,
        )

    def test_cargo_routes_linux_and_keeps_local_artifacts(self):
        from remote_cargo import cargo_arguments

        root = Path(__file__).resolve().parents[1]
        for args in (["test", "--workspace"], ["+stable", "check", "-p", "velune-ai"],
                     ["clippy", "--", "-D", "warnings"], ["test", "--", "--help"],
                     ["nextest", "run", "--workspace", "--no-fail-fast"], ["nextest", "list", "-p", "velune-ai"]):
            with self.subTest(args=args):
                self.assertEqual(cargo_arguments(["cargo", *args], root, root, {}), args)
        for args in (["test", "--target=aarch64-apple-darwin"], ["check", "--target", "aarch64-apple-ios"],
                     ["test", "--no-run"], ["check", "--target-dir=local-artifacts"], ["build", "-p", "velune-bindings"],
                     ["test", "--manifest-path", "../external/Cargo.toml"], ["test", "--help"],
                     ["nextest", "run", "--no-run"], ["nextest", "self", "update"], ["nextest"]):
            with self.subTest(args=args):
                self.assertIsNone(cargo_arguments(["cargo", *args], root, root, {}))
        self.assertIsNone(cargo_arguments(["cargo", "check"], root, root, {"CARGO_BUILD_TARGET": "aarch64-apple-darwin"}))

    def test_wire_contract_runs_remotely_and_returns_the_updated_snapshot(self):
        import remote_cargo

        root = Path("/work/velune")
        update = ["cargo", "xtask", "wire-contract", "--update"]
        self.assertEqual(remote_cargo.cargo_arguments(update, root, root, {}), update[1:])
        self.assertIsNone(remote_cargo.cargo_arguments(["cargo", "xtask", "other"], root, root, {}))
        for args, code, copies in ((update[1:], 0, 1), (update[1:], 1, 0), (["xtask", "wire-contract"], 0, 0)):
            with self.subTest(args=args, code=code), \
                    patch.object(sys, "argv", ["remote_cargo.py", "host", *args]), \
                    patch("remote_cargo.Path.cwd", return_value=remote_cargo.ROOT), \
                    patch("remote_cargo.prepared_source") as prepared, \
                    patch("remote_cargo.worker", return_value=code), \
                    patch("remote_cargo.supervised", return_value=0) as copy:
                prepared.return_value.__enter__.return_value = "key"
                self.assertEqual(remote_cargo.main(), code)
                self.assertEqual(copy.call_count, copies)

    def test_local_config_and_package_routes(self):
        from remote_cargo import cargo_arguments, configured_target

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cargo_home = root / "cargo"
            config = root / ".cargo"
            config.mkdir()
            (config / "config.toml").write_text('[build]\ntarget = "aarch64-apple-darwin"\n')
            self.assertTrue(configured_target(root, {"CARGO_HOME": str(cargo_home)}))
            with patch("remote_cargo.MACOS_ONLY_PACKAGES", {"desktop-only"}):
                for args in (["test", "--workspace"], ["test", "-p", "desktop-only@1.0"], ["check", "-p", "desktop-*"]):
                    self.assertIsNone(cargo_arguments(["cargo", *args], root, root, {}))
                self.assertEqual(cargo_arguments(["cargo", "test", "-p", "portable"], root, root, {}),
                                 ["test", "-p", "portable"])

    @unittest.skipUnless(os.name == "posix", "Linux worker locking")
    def test_new_arrival_cannot_pass_a_queued_build_between_ssh_checks(self):
        import contextlib

        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as owner:
            root = Path(tmp)
            owner.enter_context(worker.file_lock(root / "build.lock"))
            events = []

            def cancel_later_request():
                events.append("later waits")
                raise worker.Disconnected

            def first_is_queued():
                events.append("first waits")
                # The active build finishes. A second request arrives while
                # the earlier one has not yet resumed polling its SSH channel.
                owner.close()
                with self.assertRaises(worker.Disconnected):
                    with worker.build_slot(root, cancel_later_request):
                        self.fail("new arrival took the earlier build's slot")

            deadline = time.monotonic() + 5

            def check_channel(_timeout):
                self.assertLess(time.monotonic(), deadline, "build queue did not drain")

            with patch.object(worker, "connected", check_channel):
                with worker.build_slot(root, first_is_queued):
                    events.append("first starts")
                with worker.build_slot(root, lambda: self.fail("cancelled request still blocks builds")):
                    events.append("next starts")
            self.assertEqual(events, ["first waits", "later waits", "first starts", "next starts"])

    def test_waiting_build_starts_when_the_build_ahead_finishes(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            ahead = worker.build_slot(root, None)
            ahead.__enter__()
            running = [ahead]

            def finish_ahead(_timeout):
                # Finishing removes the ticket this waiter already has open.
                running.pop().__exit__(None, None, None)

            events = []
            with patch.object(worker, "connected", finish_ahead):
                with worker.build_slot(root, lambda: events.append("queued")):
                    events.append("started")
            self.assertEqual(events, ["queued", "started"])
            self.assertEqual(list(root.glob("build-ticket-*")), [])

    def test_crashed_remote_worker_releases_its_place_in_line(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as tmp:
            command = """import os, sys
from pathlib import Path
from remote_build_worker import build_slot
with build_slot(Path(sys.argv[1]), None):
    os._exit(23)
"""
            child = subprocess.run([sys.executable, "-B", "-c", command, tmp],
                                   cwd=Path(__file__).parent, timeout=10)
            self.assertEqual(child.returncode, 23)
            with worker.build_slot(Path(tmp), lambda: self.fail("dead worker retained its slot")):
                pass

    def test_login_processes_do_not_keep_every_mirror_in_use(self):
        # The kernel hides these same-user processes from us; they run on every host someone is logged in to.
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            proc, mirror = Path(directory) / "proc", Path(directory) / "mirror"
            mirror.mkdir()

            def process(pid, comm, hidden):
                entry = proc / str(pid)
                (entry / "fd").mkdir(parents=True)
                (entry / "comm").write_text(comm + "\n")
                (entry / "maps").write_text("")
                (entry / "cwd").symlink_to("/")
                (entry / "exe").symlink_to("/bin/sh")
                if hidden:
                    (entry / "fd").chmod(0)
                    self.addCleanup(lambda: entry.exists() and (entry / "fd").chmod(0o700))
                return entry

            entries = [process(pid, comm, True) for pid, comm in
                       ((1000001, "systemd"), (1000002, "(sd-pam)"), (1000003, "sshd-session"))]
            self.assertFalse(worker.in_use(mirror, proc))
            entries.append(process(1000004, "cargo", True))
            self.assertTrue(worker.in_use(mirror, proc), "an unreadable build process must still fail closed")
            for entry in entries:
                (entry / "fd").chmod(0o700)
            self.assertFalse(worker.in_use(mirror, proc))
            (entries[-1] / "cwd").unlink()
            (entries[-1] / "cwd").symlink_to(mirror)
            self.assertTrue(worker.in_use(mirror, proc))

    def test_automatic_prune_preview_and_apply_preserve_mirror_source_and_outputs(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "velune-remote"
            key = "a" * 32
            mirror = root / "worktrees" / key
            cache = mirror / "target/debug/incremental"
            cache.mkdir(parents=True)
            (cache / "query-cache.bin").write_bytes(b"generated")
            source = mirror / "source/user.rs"
            source.parent.mkdir()
            source.write_text("uncommitted")
            stamp = time.time() - 20 * 86400
            os.utime(mirror, (stamp, stamp))
            worker.prune(root, live=set(), apply=False)
            self.assertTrue(cache.exists())
            self.assertFalse((root / "locks").exists())
            with worker.worktree_lock(root, key):
                worker.prune(root, live=set(), apply=True)
                self.assertTrue(cache.exists())
            with worker.file_lock(cache.parent / ".cargo-build-lock"):
                worker.prune(root, live=set(), apply=True)
                self.assertTrue(cache.exists())
            with patch.object(worker, "in_use", return_value=True):
                worker.prune(root, live=set(), apply=True)
                self.assertTrue(cache.exists())
            (cache / "evidence").mkdir()
            (cache / "evidence/shot.png").write_bytes(b"proof")
            worker.prune(root, live=set(), apply=True)
            self.assertTrue(cache.exists())
            (cache / "evidence/shot.png").unlink()
            (cache / "evidence").rmdir()
            with patch.object(Path, "home", return_value=root.parent), \
                    patch.object(worker, "connected"), patch.object(worker.signal, "signal"), \
                    patch.object(worker.os, "umask"), patch.object(worker, "prune", wraps=worker.prune) as prune, \
                    patch.object(sys, "argv", ["worker", "prepare", "b" * 32]):
                worker.main()
                prune.assert_called_once()
            worker.prune(root, live=set())
            self.assertFalse(cache.exists())
            self.assertEqual(source.read_text(), "uncommitted")

    def test_remote_detach_rejects_cache_replaced_during_scan(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            cache = root / "incremental"
            cache.mkdir()
            artifact = cache / "query-cache.bin"
            artifact.write_bytes(b"generated")
            info = worker.inspect_tree(cache)
            self.assertEqual(info.reason, "")
            artifact.write_bytes(b"changed by producer")
            with self.assertRaises(RuntimeError):
                worker.remove_tree(cache, info.identity)
            self.assertEqual(artifact.read_bytes(), b"changed by producer")

    def test_remote_lock_never_acquires_through_a_symlink(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            target = root / "user-data"
            target.write_text("keep")
            lock = root / "build.lock"
            lock.symlink_to(target)
            with self.assertRaises(ValueError), worker.file_lock(lock):
                self.fail("linked lock was acquired")
            with worker.file_lock(lock, wait=False, create=False) as idle:
                self.assertFalse(idle)
            self.assertEqual(target.read_text(), "keep")

    def test_prune_removes_old_orphan_mirrors_even_with_an_apk_but_needs_a_live_list(self):
        from remote_build_worker import file_lock, prune, worktree_lock

        # The test host's real free space must not switch this to the low-disk rules.
        with tempfile.TemporaryDirectory() as directory, \
                patch("remote_build_worker.free_bytes", return_value=1 << 50):
            root = Path(directory)
            gone, busy_gone, alive, preparing, recent = (letter * 32 for letter in "ef012")
            caches = {}
            for key in (gone, busy_gone, alive, preparing, recent, "unrelated"):
                mirror = root / "worktrees" / key
                caches[key] = mirror / "target/debug/incremental"
                caches[key].mkdir(parents=True)
                (mirror / "app.apk").write_bytes(b"built")
                stamp = time.time() - (0 if key == recent else 3 * 86400)
                os.utime(mirror, (stamp, stamp))
            for live in (None, set()):
                prune(root, keep=preparing, live=live, apply=True)
                self.assertTrue(caches[gone].is_dir())
            prune(root, keep=preparing, live={alive}, apply=False)
            self.assertTrue((root / "worktrees" / gone).is_dir())
            # A build on another mirror must not stop reclamation on a busy host.
            with worktree_lock(root, busy_gone), file_lock(root / "build.lock"):
                prune(root, keep=preparing, live={alive}, apply=True)
            self.assertFalse((root / "worktrees" / gone).exists())
            for key in (busy_gone, alive, preparing, recent, "unrelated"):
                self.assertEqual((root / "worktrees" / key / "app.apk").read_bytes(), b"built")

    def test_low_disk_prune_evicts_idle_caches_least_recently_used_first(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            oldest, busy, middle, newest, current = (letter * 32 for letter in "12345")
            caches = {}
            for age, key in enumerate((oldest, busy, middle, newest, current)):
                mirror = root / "worktrees" / key
                cache = mirror / "target/debug/deps"
                cache.mkdir(parents=True)
                (cache / "libdep-0123456789abcdef.rlib").write_bytes(b"compiled")
                caches[key] = cache
                stamp = time.time() - 3 * 86400 + age
                os.utime(mirror, (stamp, stamp))
            live = frozenset(caches)
            def free(_root):
                return 1 + sum(not path.exists() for path in caches.values())

            with patch.object(worker, "free_bytes", side_effect=free), \
                    patch.object(worker, "low_free", return_value=3), \
                    worker.worktree_lock(root, busy):
                worker.prune(root, keep=current, live=live, apply=True)
            self.assertEqual({key for key, path in caches.items() if path.exists()}, {busy, newest, current})
            self.assertEqual(len(list((root / "worktrees").iterdir())), 5)

    def test_superseded_test_binaries_go_before_a_recent_mirrors_compiled_dependencies(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            recent, busy = (root / "worktrees" / (k * 32) for k in "ab")
            files = {}
            for mirror in (recent, busy):
                deps = mirror / "target/debug/deps"
                deps.mkdir(parents=True)
                for age, name in ((9, "app-" + "1" * 16), (5, "app-" + "2" * 16), (9, "shipped-" + "3" * 16),
                                  (8, "shipped-" + "4" * 16), (9, "libapp-" + "5" * 16 + ".rlib")):
                    path = files[mirror, name] = deps / name
                    path.write_bytes(b"x" * 8192)
                    path.chmod(0o755 if "." not in name else 0o644)
                    os.utime(path, (time.time() - age * 60,) * 2)
                os.link(deps / ("shipped-" + "3" * 16), deps.parent / "shipped")
            old = files[recent, "app-" + "1" * 16]
            with patch.object(worker, "low_free", return_value=3), patch.object(worker, "free_bytes", return_value=1), \
                    worker.worktree_lock(root, busy.name):
                live = frozenset((recent.name, busy.name))
                worker.prune(root, live=live, apply=False)
                self.assertTrue(old.exists())
                worker.prune(root, live=live, apply=True)
            self.assertEqual({path for path in files.values() if not path.exists()}, {old})
            # An ordinary build keeps variants that were used within the last hours.
            self.assertEqual(worker.trim_test_binaries(busy, min_age=3600), 0)

    def test_disk_pressure_prefers_incremental_cache_to_losing_compiled_dependencies(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            busy, idle, current = (root / "worktrees" / (k * 32) for k in "abc")
            for mirror in (busy, idle, current):
                (mirror / "target/debug/incremental").mkdir(parents=True)
                (mirror / "target/debug/deps").mkdir()
                (mirror / "target/debug/deps/libdep-0123456789abcdef.rlib").write_bytes(b"compiled")
                stamp = time.time() - 3 * 86400
                os.utime(mirror, (stamp, stamp))
            cache = idle / "target/debug/incremental"
            with worker.worktree_lock(root, busy.name), \
                    patch.object(worker, "free_bytes", side_effect=lambda _: 0 if cache.exists() else worker.LOW_FREE):
                worker.prune(root, keep=current.name, apply=True)
            self.assertFalse(cache.exists())
            for mirror in (busy, current):
                self.assertTrue((mirror / "target/debug/incremental").is_dir())
            self.assertEqual((idle / "target/debug/deps/libdep-0123456789abcdef.rlib").read_bytes(), b"compiled")

    @unittest.skipUnless(os.name == "posix", "Linux worker locking")
    def test_build_rechecks_disk_after_waiting_and_keeps_android_artifact(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            key = "b" * 32
            root = home / "velune-remote"
            mirror = root / "worktrees" / key
            cache = mirror / "target/debug/incremental"
            apk = mirror / "source/app.apk"
            apk.parent.mkdir(parents=True)
            (root / "min-free-gib").write_text("5")

            def finish(*args):
                cache.mkdir(parents=True, exist_ok=True)
                apk.write_bytes(b"built")
                return 0

            def build(free):
                with patch.object(worker, "build", side_effect=finish), \
                        patch.object(worker, "connected"), patch.object(worker, "free_bytes", return_value=free), \
                        patch.object(worker.signal, "signal"), patch.object(worker.os, "umask"), \
                        patch.object(Path, "home", return_value=home), \
                        patch.object(sys, "argv", ["worker", "android", key, "test"]):
                    self.assertEqual(worker.main(), 0)

            build(worker.APPLE_START_FREE_BYTES)
            self.assertTrue(cache.exists())
            build(worker.APPLE_START_FREE_BYTES - 1)
            self.assertFalse(cache.exists())
            self.assertEqual(apk.read_bytes(), b"built")

            # A compiler output symlink cannot direct reclamation outside the mirror.
            (mirror / "target/debug").rename(mirror / "target/debug-before-link")
            (mirror / "target/debug").symlink_to(home)
            build(0)
            self.assertTrue((home / "incremental").is_dir())

    def test_live_keys_cover_existing_worktrees_per_host(self):
        import remote_build

        with tempfile.TemporaryDirectory() as directory:
            main = Path(directory) / "main"
            subprocess.run(["git", "init", "-q", str(main)], check=True)
            subprocess.run(["git", "-C", str(main), "-c", "user.name=t", "-c", "user.email=t@t",
                            "commit", "-q", "--allow-empty", "-m", "x"], check=True)
            linked = Path(directory) / "linked"
            subprocess.run(["git", "-C", str(main), "worktree", "add", "-q", "-b", "b", str(linked)], check=True)
            (main / ".svc.env.local").write_text("VELUNE_REMOTE_CACHE_IDENTITIES=.device-release\n")
            keys = remote_build.live_keys("h1", main)
            self.assertEqual(keys, sorted({remote_build.worktree_key(main, "h1"),
                                           remote_build.worktree_key(linked, "h1"),
                                           remote_build.worktree_key(main / ".device-release", "h1")}))
            self.assertNotEqual(keys, remote_build.live_keys("h2", main))

    def test_builds_run_in_a_budgeted_user_scope_when_systemd_is_available(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as runtime:
            with patch.dict(os.environ, {"XDG_RUNTIME_DIR": runtime}), \
                    patch.object(worker.shutil, "which", return_value="/usr/bin/systemd-run"):
                self.assertEqual(worker.scoped(["cargo", "test"], {"A": "1"}), (["cargo", "test"], {"A": "1"}))
                manager = Path(runtime, "systemd/private")
                manager.parent.mkdir()
                manager.touch()
                with patch.object(Path, "read_text", return_value=f"MemTotal: {20 * 1024 ** 2} kB\n"):
                    command, environment = worker.scoped(["cargo", "test"], {"A": "1"})
        self.assertEqual(command[:3], ["systemd-run", "--user", "--scope"])
        self.assertIn(f"MemoryMax={8 * 1024 ** 3}", command)
        self.assertIn(f"MemoryHigh={6 * 1024 ** 3}", command)
        self.assertEqual(command[-2:], ["cargo", "test"])
        self.assertEqual(environment, {"A": "1", "XDG_RUNTIME_DIR": runtime})

    def test_cargo_tests_install_missing_or_outdated_runtime_packages_once(self):
        import remote_build_worker as worker

        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            wanted = source / "packages/agent-runtime/runtime-support/package-lock.json"
            runtime = source / "build-output/runtime-support"
            wanted.parent.mkdir(parents=True)
            wanted.write_text("one")

            def install(command, **_options):
                (runtime / "node_modules").mkdir(parents=True, exist_ok=True)
                (runtime / "node_modules/.package-lock.json").touch()
                (runtime / "package-lock.json").write_bytes(wanted.read_bytes())
                return 0

            with patch.object(worker, "run", side_effect=install) as run:
                self.assertEqual(worker.test_modules(source, {}), runtime / "node_modules")
                worker.test_modules(source, {})
                self.assertEqual(run.call_count, 1)
                wanted.write_text("two")
                worker.test_modules(source, {})
                self.assertEqual(run.call_count, 2)
                (runtime / "node_modules/.package-lock.json").unlink()
                worker.test_modules(source, {})
                self.assertEqual(run.call_count, 3)
            with patch.object(worker, "run", return_value=1), self.assertRaisesRegex(RuntimeError, "安装失败"):
                wanted.write_text("three")
                worker.test_modules(source, {})

    def test_remote_cargo_trims_debug_info_without_touching_the_manifest(self):
        import remote_build_worker as worker

        self.assertEqual(worker.CARGO_DEBUG_ENV["CARGO_PROFILE_DEV_DEBUG"], "line-tables-only")
        self.assertEqual(worker.CARGO_DEBUG_ENV["CARGO_PROFILE_TEST_DEBUG"], "line-tables-only")
        command = worker.cargo_command(["+stable", "test", "-p", "x"])
        self.assertEqual(command[:2], ["cargo", "+stable"])
        self.assertIn('profile.dev.package."*".debug=0', command)
        self.assertEqual(command[-3:], ["test", "-p", "x"])
        self.assertEqual(worker.cargo_command(["check"])[-1], "check")

    def test_unreachable_hosts_stop_the_build_instead_of_loading_the_mac(self):
        import remote_build

        with (patch.dict(os.environ, {remote_build.SETTING: "invalid.example"}),
              patch.object(remote_build.subprocess, "run", return_value=subprocess.CompletedProcess([], 255)),
              patch("sys.stderr", new_callable=io.StringIO)):
            with self.assertRaises(remote_build.RemoteError) as failure:
                remote_build.reachable_host()
            self.assertNotIn("=local", str(failure.exception), "agents follow a hint to build locally")
            self.assertEqual(os.environ[remote_build.SETTING], "invalid.example")

    def test_explicit_local_gradle_still_waits_for_mac_resources(self):
        import remote_android

        with (patch.dict(os.environ, {"VELUNE_REMOTE_BUILD_HOST": "local"}),
              patch.object(sys, "argv", ["remote_android.py", "gradle", ":app:testDebugUnitTest"]),
              patch.object(remote_android.os, "execve", side_effect=SystemExit) as execute,
              self.assertRaises(SystemExit)):
            os.environ.pop("VELUNE_ADMISSION_LEASE", None)
            remote_android.main()
        self.assertIn("host_admission.py", " ".join(execute.call_args.args[1]))

    def test_cached_source_only_replaces_changed_inputs(self):
        import remote_build

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            def git(*args):
                subprocess.run(["git", *args], cwd=root, check=True, stdout=subprocess.DEVNULL)

            git("init", "-q")
            (root / ".gitignore").write_text("/build-output/\n")
            code = root / "code"
            code.mkdir()
            main = code / "main.rs"
            main.write_text("aaa")
            (code / "extra").write_text("extra")
            git("add", ".")
            git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture")

            def build(host="one", env=None):
                with patch.object(remote_build, "worker", return_value=0), \
                        patch.object(remote_build, "push_source") as upload, \
                        remote_build.prepared_source(root, host, root, env or {}):
                    return upload.call_args.args[2]

            def identity(path):
                info = path.stat()
                return info.st_ino, info.st_mtime_ns, info.st_ctime_ns

            cache = build()
            staged = cache / "code/main.rs"
            self.assertFalse(staged.samefile(main))
            before = {p: identity(p) for p in cache.rglob("*")}
            self.assertEqual(build(), cache)
            self.assertEqual({p: identity(p) for p in cache.rglob("*")}, before)
            old = main.stat()
            main.write_text("bbb")
            os.utime(main, ns=(old.st_atime_ns, old.st_mtime_ns))
            self.assertEqual(staged.read_text(), "aaa")
            build()
            self.assertEqual(staged.read_text(), "bbb")
            self.assertEqual(identity(cache / "code/extra"), before[cache / "code/extra"])
            main.chmod(0o755)
            build()
            self.assertTrue(os.access(staged, os.X_OK))
            self.assertNotEqual(build("two"), cache)

            # A path can become sensitive without a change in its content.
            build(env={"ANDROID_RELEASE_KEYSTORE_PATH": str(main)})
            self.assertFalse(staged.exists())
            (code / "extra").unlink()
            main.unlink()
            code.rmdir()
            code.write_text("file replacing a directory")
            build()
            self.assertEqual((cache / "code").read_text(), code.read_text())
            code.unlink()
            code.mkdir()
            main.write_text("after rename")
            build()
            self.assertEqual(staged.read_text(), main.read_text())
            self.assertFalse((cache / "code/extra").exists())
            import json
            manifest = json.loads((cache / "SOURCE-ARCHIVE.json").read_text())
            self.assertEqual(manifest["source_tree_sha256"], remote_build.source_tree_digest(cache))
            with patch.object(remote_build, "configured_hosts", return_value=["one"]), \
                    patch.object(remote_build, "worker", return_value=0):
                remote_build.reclaim(root, apply=True)
            self.assertFalse(cache.exists())

    def test_staging_repairs_interrupted_copies_and_does_not_follow_cached_links(self):
        import remote_build

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            stage, outside = root / "cache", root / "outside"
            stage.mkdir()
            outside.mkdir()
            (outside / "safe").write_text("leave alone")
            (stage / "dir").symlink_to(outside, target_is_directory=True)
            (stage / "unfinished").write_text("partial")
            (stage / "SOURCE-ARCHIVE.json").symlink_to(outside / "safe")
            src = root / "src"
            src.write_text("complete")
            # Identical bytes must not permit a permission change on an outside inode.
            os.link(src, stage / "linked")
            executable = root / "executable"
            executable.write_bytes(src.read_bytes())
            executable.chmod(0o755)
            paths = [(Path("dir/safe"), src), (Path("unfinished"), src), (Path("linked"), executable)]
            with patch.object(remote_build, "source_files", return_value=paths), \
                    patch.object(remote_build, "source_provenance", return_value={}):
                remote_build.stage_source(root, stage, {})
            self.assertEqual((outside / "safe").read_text(), "leave alone")
            self.assertEqual((stage / "dir/safe").read_text(), "complete")
            self.assertEqual((stage / "unfinished").read_text(), "complete")
            self.assertFalse(os.access(src, os.X_OK))
            self.assertTrue(os.access(stage / "linked", os.X_OK))
            self.assertFalse((stage / "SOURCE-ARCHIVE.json").is_symlink())

    def test_unchanged_sync_keeps_cargo_build_script_input_directory_fresh(self):
        import remote_build

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, destination = root / "stage", root / "mirror"
            bridge = source / "relaykit-bridge"
            bridge.mkdir(parents=True)
            go_mod = bridge / "go.mod"
            go_mod.write_text("go 1.26\n")

            def local_rsync(command):
                args = command.copy()
                for option in ("-e", "--rsync-path"):
                    i = args.index(option)
                    del args[i:i + 2]
                args[-1] = f"{destination}/"
                return subprocess.run(args, check=True).returncode

            with patch.object(remote_build, "supervised", side_effect=local_rsync):
                remote_build.push_source("unused", "a" * 32, source)
                mirrored = destination / bridge.name
                timestamp = mirrored.stat().st_mtime_ns
                # Another source snapshot has a new staging directory timestamp.
                os.utime(bridge, ns=(timestamp + 4_000_000_000,) * 2)
                remote_build.push_source("unused", "a" * 32, source)
                self.assertEqual(mirrored.stat().st_mtime_ns, timestamp)
                go_mod.write_text("go 1.27\n")
                remote_build.push_source("unused", "a" * 32, source)
                self.assertEqual((mirrored / go_mod.name).read_text(), "go 1.27\n")


if __name__ == "__main__":
    unittest.main()
