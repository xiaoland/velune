import contextlib
import io
import os
import subprocess
import sys
import tempfile
import time
import unittest
from argparse import Namespace
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import build_disk as disk
from build_lock import FileLock


class DiskTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.primary = self.root / 'primary'
        self.worktree = self.root / 'task'
        self.temp = self.root / 'tmp'
        for path in (self.primary, self.worktree, self.temp):
            path.mkdir()
        self.roots = [self.primary, self.worktree]
        self.real_activity = disk.activity
        patch.object(disk, 'MIN_SIZE', 0).start()
        self.activity = patch.object(disk, 'activity', return_value=[]).start()
        self.addCleanup(patch.stopall)
        self.real_git = disk.git_protection
        self.git = patch.object(disk, 'git_protection', return_value=set()).start()
        self.merged = patch.object(disk, 'merged_clean', return_value=False).start()
        self.used = patch.object(disk, 'last_builds', return_value={}).start()
        patch("build_gate.lock_path", return_value=self.root / "agent-build.lock").start()

    def cache(self, root=None, name='libx-0123456789abcdef.rlib', age=10):
        root = root or self.worktree
        path = root / 'build-output/cross-rust/debug/deps'
        path.mkdir(parents=True, exist_ok=True)
        file = path / name
        file.write_bytes(b'x' * 8192)
        stamp = time.time() - age * 86400
        os.utime(file, (stamp, stamp))
        os.utime(path, (stamp, stamp))
        return path

    def run_reclaim(self, apply=False, budget=0):
        return disk.reclaim(self.roots, self.temp, budget, 0, apply=apply, current=None)

    def test_preview_is_read_only_and_apply_reclaims_only_cache(self):
        cache = self.cache(name='libiroh.rlib')
        primary = self.cache(self.primary, age=1)
        unknown = self.worktree / 'build-output/custom/user.txt'
        unknown.parent.mkdir(parents=True)
        unknown.write_text('user')
        evidence = self.worktree / 'build-output/checks/shot.png'
        evidence.parent.mkdir()
        evidence.write_bytes(b'proof')
        source = self.worktree / 'new.rs'
        source.write_text('user')
        self.assertGreater(self.run_reclaim().selected_bytes, 0)
        self.assertFalse((self.worktree / 'build-output/build-state').exists())
        self.assertTrue(cache.exists())
        self.run_reclaim(apply=True)
        self.assertFalse(cache.exists())
        self.assertTrue(evidence.exists())
        self.assertTrue(source.exists())
        self.assertTrue(primary.exists())
        self.assertTrue(unknown.exists())

    def test_primary_only_old_compiler_caches_and_daily_reinstall_lock(self):
        cache = self.cache(self.primary)
        daily = self.primary / "build-output/ios-daily/Build/Products"
        daily.mkdir(parents=True)
        self.used.return_value = {self.primary: time.time()}
        with patch.dict(os.environ, {"VELUNE_REINSTALL_LOCK_NAMES": "reinstall-device-a.lock,reinstall-device-b.lock"}):
            for lock in (self.root / "agent-build.priority.lock", self.primary / ".git/reinstall-device-a.lock",
                         self.primary / ".git/reinstall-device-b.lock"):
                with FileLock(lock):
                    self.run_reclaim(apply=True)
                    self.assertTrue(cache.exists())
            self.run_reclaim(apply=True)
            self.assertFalse(cache.exists())
            self.assertTrue(daily.exists())

    def test_cold_merged_products_dependencies_and_files(self):
        relatives = ("build-output/macos-dev/Velune Dev.app", "build-output/ios/Build/Products",
                     "build-output/ios/SourcePackages", ".build/repositories", ".build/checkouts",
                     "build-output/remote-source", "build-output/native-reuse", "build-output/apple-native")
        for relative in relatives:
            path = self.worktree / relative
            path.mkdir(parents=True)
            (path / "generated").write_bytes(b"x" * 8192)
        cargo = self.worktree / "build-output/cross-rust/debug/libvelune_bindings.dylib"
        generator = self.worktree / "build-output/build-tools/debug/velune-bindgen"
        for artifact in (cargo, generator):
            artifact.parent.mkdir(parents=True, exist_ok=True)
            artifact.write_bytes(b"x" * 8192)
        evidence = self.worktree / "build-output/verification/shot.png"
        evidence.parent.mkdir()
        evidence.write_text("proof")
        stamp = time.time() - 4 * 86400
        for path in sorted(self.worktree.rglob("*"), reverse=True):
            os.utime(path, (stamp, stamp))
        os.utime(self.worktree, (stamp, stamp))
        self.run_reclaim(apply=True)
        self.assertTrue(cargo.exists())
        self.assertTrue(all((self.worktree / path).exists() for path in relatives))
        self.merged.return_value = True
        self.used.return_value = {self.worktree: time.time() - 2 * 86400}
        self.run_reclaim(apply=True)
        self.assertTrue(generator.exists())
        self.assertTrue(all((self.worktree / path).exists() for path in relatives))
        self.used.return_value = {}
        self.activity.return_value = [(self.worktree / relatives[0], "打开的路径")]
        self.run_reclaim(apply=True)
        self.assertTrue((self.worktree / relatives[0]).exists())
        self.assertFalse(cargo.exists())
        self.assertFalse(generator.exists())
        self.assertTrue(all(not (self.worktree / path).exists() for path in relatives[1:]))
        self.assertEqual(evidence.read_text(), "proof")
        self.activity.return_value = []
        self.run_reclaim(apply=True)
        self.assertFalse((self.worktree / relatives[0]).exists())

    def test_cold_dependency_with_user_changes_and_protected_data(self):
        checkout = self.worktree / ".build/checkouts/dependency"
        checkout.mkdir(parents=True)
        subprocess.run(["git", "init", "-q", str(checkout)], check=True)
        source = checkout / "source.swift"
        source.write_text("original")
        subprocess.run(["git", "-C", str(checkout), "add", "."], check=True)
        subprocess.run(["git", "-C", str(checkout), "-c", "user.name=t", "-c", "user.email=t@t",
                        "commit", "-qm", "fixture"], check=True)
        source.write_text("uncommitted")
        proof = self.worktree / "build-output/native-reuse/verification/proof.txt"
        proof.parent.mkdir(parents=True)
        proof.write_text("keep")
        external = self.root / "external"
        external.write_text("not a build artifact")
        bundle = self.worktree / "build-output/macos-dev/Velune Dev.app"
        bundle.mkdir(parents=True)
        (bundle / "generated").write_bytes(b"x" * 8192)
        (bundle / "link").symlink_to(external)
        for relative in ("build-state", "checks", "development", "runtime-support", "instances"):
            path = self.worktree / "build-output" / relative / "proof"
            path.parent.mkdir()
            path.write_text("user data")
        stamp = time.time() - 4 * 86400
        for path in sorted(self.worktree.rglob("*"), reverse=True):
            os.utime(path, (stamp, stamp), follow_symlinks=False)
        os.utime(self.worktree, (stamp, stamp))
        self.merged.return_value = True
        self.run_reclaim(apply=True)
        self.assertEqual(source.read_text(), "uncommitted")
        self.assertEqual(proof.read_text(), "keep")
        self.assertEqual(external.read_text(), "not a build artifact")
        self.assertFalse(bundle.exists())
        for relative in ("build-state", "checks", "development", "runtime-support", "instances"):
            self.assertEqual((self.worktree / "build-output" / relative / "proof").read_text(), "user data")
        source.write_text("original")
        os.utime(source, (stamp, stamp))
        result = self.run_reclaim(apply=True)
        self.assertFalse(checkout.exists(), [(str(item.candidate.path), item.reason) for item in result.items
                                            if item.candidate.path == checkout.parent])

    def test_other_process_cwd_does_not_protect_tree_open_file_does(self):
        cache = self.cache()
        self.activity.return_value = [(self.worktree, "PID 60306 打开的路径")]
        self.assertGreater(self.run_reclaim().selected_bytes, 0)
        self.activity.return_value += [(next(cache.iterdir()), "打开的路径")]
        self.assertEqual(self.run_reclaim().selected_bytes, 0)
        self.activity.return_value = [(self.worktree, "PID 12 工作目录")]
        self.assertEqual(self.run_reclaim().selected_bytes, 0)

    def test_only_build_and_app_processes_protect_cwd(self):
        from reclaim_worktree import UID, Process

        tools = ("ssh", "velune", "cargo", "XCBBuildService", "Velune", "VeluneDev")
        rows = {pid: Process(pid, 1, UID, "S", "", tool, tool)
                for pid, tool in enumerate(tools, 10)}
        output = "".join(f"p{pid}\nfcwd\nn{self.worktree}\n" for pid in rows)
        with patch("reclaim_worktree.processes", return_value=rows), \
                patch("host_admission.state_dir", return_value=self.temp), \
                patch("macos_identity.DEVELOPMENT_TEMP", self.temp), \
                patch("build_disk.subprocess.run", return_value=SimpleNamespace(
                    stdout=output, stderr="", returncode=0)):
            snapshot = self.real_activity()
        reasons = {reason for path, reason in snapshot if path == self.worktree}
        for pid in (10, 11):
            self.assertIn(f"PID {pid} 打开的路径", reasons)
        for pid in (12, 13, 14, 15):
            self.assertIn(f"PID {pid} 工作目录", reasons)

    def test_git_tracked_or_unignored_user_file_in_cache_is_preserved(self):
        cache = self.cache()
        subprocess.run(["git", "init", "-q", str(self.worktree)], check=True)
        file = next(cache.iterdir())
        self.git.side_effect = self.real_git
        self.run_reclaim(apply=True)
        self.assertTrue(file.exists())
        (self.worktree / ".gitignore").write_text("build-output/\n")
        subprocess.run(["git", "-C", str(self.worktree), "add", "-f", str(file)], check=True)
        self.run_reclaim(apply=True)
        self.assertTrue(file.exists())

    def test_symlink_and_foreign_mount_preserved(self):
        cache = self.cache()
        outside = self.root / 'outside'
        outside.write_text('user')
        link = cache / 'liby-0123456789abcdef.rlib'
        link.symlink_to(outside)
        stamp = time.time() - 10 * 86400
        os.utime(link, (stamp, stamp), follow_symlinks=False)
        os.utime(cache, (stamp, stamp))
        self.run_reclaim(apply=True)
        self.assertTrue(cache.exists())
        self.assertEqual(outside.read_text(), 'user')

    def test_foreign_mount_inside_cache_is_retained(self):
        cache = self.cache()
        file = next(cache.iterdir())
        real = Path.lstat
        def foreign(path):
            info = real(path)
            if path.name == file.name:
                fields = {key: getattr(info, key) for key in (
                    "st_dev", "st_ino", "st_mode", "st_size", "st_mtime_ns", "st_ctime_ns",
                    "st_uid", "st_mtime", "st_atime", "st_blocks", "st_nlink")}
                fields["st_dev"] += 1
                return SimpleNamespace(**fields)
            return info
        with patch.object(Path, "lstat", foreign):
            self.run_reclaim(apply=True)
        self.assertTrue(file.exists())

    def test_instance_runtime_scope_and_protected_data(self):
        from macos_identity import DEVELOPMENT_TEMP, worktree_scope
        cache = self.cache()
        scope = DEVELOPMENT_TEMP / f"velune-macos-{os.getuid()}" / worktree_scope(self.worktree)
        for active in (scope / "Velune Dev.app/Contents/MacOS/Velune", self.worktree, next(cache.iterdir())):
            self.activity.return_value = [(active, "运行实例")]
            self.run_reclaim(apply=True)
            self.assertTrue(cache.exists())
        self.activity.return_value = []
        protected = (".velune/session.jsonl", "build-output/macos-dev/identity",
                     "build-output/build-state/results/macos.json", "build-output/checks/capture.png")
        for relative in protected:
            path = self.worktree / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("protected data")
        self.run_reclaim(apply=True)
        self.assertFalse(cache.exists())
        for relative in protected:
            self.assertEqual((self.worktree / relative).read_text(), "protected data")

    def test_platform_and_cargo_lock_preserve_cache(self):
        cache = self.cache()
        for lock in (self.worktree / 'build-output/build-state/locks/ios.lock', cache.parent / '.cargo-build-lock'):
            with FileLock(lock):
                self.run_reclaim(apply=True)
                self.assertTrue(cache.exists())
        self.run_reclaim(apply=True)
        self.assertFalse(cache.exists())

    def test_changed_after_plan_preserved(self):
        cache = self.cache()
        real = disk.inspect_tree
        calls = 0
        def inspect(candidate, **options):
            nonlocal calls
            calls += 1
            if calls == 2:
                file = next(cache.iterdir())
                stamp = file.stat().st_mtime
                file.write_bytes(b'rebuilt cache')
                os.utime(file, (stamp, stamp))
            return real(candidate, **options)
        with patch.object(disk, 'inspect_tree', side_effect=inspect):
            self.run_reclaim(apply=True)
        self.assertTrue(cache.exists())

    def test_cold_root_file_replaced_with_same_size_and_mtime_is_retained(self):
        from build_tree import inspect_tree, remove_tree
        file = self.worktree / "libvelune_bindings.dylib"
        file.write_bytes(b"old")
        info = inspect_tree(file, kind="cold")
        stamp = file.stat().st_mtime_ns
        file.write_bytes(b"new")
        os.utime(file, ns=(stamp, stamp))
        with self.assertRaises(RuntimeError):
            remove_tree(file, info.identity, kind="cold")
        self.assertEqual(file.read_bytes(), b"new")

    def test_swiftpm_checkout_borrowing_absolute_sibling_objects_can_be_removed(self):
        from build_tree import inspect_tree, remove_tree
        packages = self.worktree / "build-output/ios/SourcePackages"
        origin, checkout = packages / "repositories/lib", packages / "checkouts/lib"
        origin.mkdir(parents=True)
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        subprocess.run([*git, "init", "-q", origin], check=True)
        (origin / "lib.swift").write_text("let a = 1")
        subprocess.run([*git, "-C", origin, "add", "."], check=True)
        subprocess.run([*git, "-C", origin, "commit", "-qm", "lib"], check=True)
        subprocess.run([*git, "clone", "-q", "--shared", origin, checkout], check=True)
        info = inspect_tree(packages, kind="cold")
        self.assertEqual(info.reason, "")
        remove_tree(packages, info.identity, kind="cold")
        self.assertFalse(packages.exists())

    def test_swiftpm_object_store_outlives_a_kept_checkout(self):
        checkout, store = self.worktree / ".build/checkouts", self.worktree / ".build/repositories"
        (self.worktree / "build-output/build-state").mkdir(parents=True)
        for path in (checkout, store):
            path.mkdir(parents=True)
            (path / "generated").write_bytes(b"x" * 8192)
        for path, age in ((checkout / "generated", 4), (checkout, 4), (store / "generated", 9),
                          (store, 9), (self.worktree, 9)):
            stamp = time.time() - age * 86400
            os.utime(path, (stamp, stamp))
        self.merged.return_value = True
        self.activity.return_value = [(checkout, "打开的路径")]
        self.run_reclaim(apply=True)
        self.assertTrue(store.exists())
        self.activity.return_value = []
        self.run_reclaim(apply=True)
        self.assertFalse(checkout.exists())
        self.assertFalse(store.exists())

    def test_small_trees_wait_for_low_disk(self):
        cache = self.cache()
        with patch.object(disk, "MIN_SIZE", 1 << 20):
            self.run_reclaim(apply=True)
            self.assertTrue(cache.exists())
            with patch.object(disk.shutil, "disk_usage", return_value=Namespace(free=0)):
                disk.reclaim(self.roots, self.temp, 0, 1, apply=True, current=None)
        self.assertFalse(cache.exists())

    def test_budget_evicts_oldest_or_merged_first(self):
        other = self.root / 'other'
        other.mkdir()
        self.roots.append(other)
        developing = self.cache(other, age=10)
        budget = disk.sizes(disk.candidates(other))[developing]
        for merged, age in ((False, 20), (True, 1 / 24)):
            with self.subTest(merged=merged):
                first = self.cache(age=age)
                self.merged.side_effect = lambda root, merged=merged: merged and root == self.worktree
                self.run_reclaim(apply=True, budget=budget)
                self.assertFalse(first.exists())
                self.assertTrue(developing.exists())

    def test_generated_build_domains_count_and_preserve_final_outputs(self):
        generated = ("build-output/ios/Build/Intermediates.noindex", ".build/apple/Products",
                     "app/android/bindings/build/intermediates", "app/android/app/build/generated")
        protected = ("build-output/ios/Build/Products", ".build/checkouts", "app/android/app/build/outputs")
        for relative in generated + protected:
            path = self.worktree / relative
            path.mkdir(parents=True)
            file = path / "generated-or-protected"
            file.write_bytes(b"x" * 8192)
            stamp = time.time() - 10 * 86400
            os.utime(file, (stamp, stamp))
            os.utime(path, (stamp, stamp))
        result = self.run_reclaim(apply=True)
        self.assertGreater(result.total_bytes, result.selected_bytes)
        for relative in generated + protected:
            self.assertEqual((self.worktree / relative).exists(), relative in protected)

    def test_emergency_reclaims_merged_recent_cache_but_keeps_live_build(self):
        cache = self.cache(age=0)
        self.merged.return_value = True
        self.activity.return_value = [(self.worktree, '活动构建')]
        minimum = disk.shutil.disk_usage(self.temp).free + disk.GIB
        disk.reclaim(self.roots, self.temp, 0, minimum, apply=True)
        self.assertTrue(cache.exists())
        self.activity.return_value = []
        disk.reclaim(self.roots, self.temp, 0, minimum, apply=True)
        self.assertFalse(cache.exists())

    def test_recent_admission_observation_failure_and_current_checkout(self):
        cache = self.cache()
        disk.reclaim(self.roots, self.temp, 0, 0, apply=True, current=self.worktree)
        self.assertTrue(cache.exists())
        self.used.return_value = {self.worktree: time.time()}
        self.run_reclaim(apply=True)
        self.assertTrue(cache.exists())
        self.used.return_value = {}
        self.activity.side_effect = RuntimeError("unknown owner")
        self.run_reclaim(apply=True)
        self.assertTrue(cache.exists())

    def test_opt_in_required_before_scanning(self):
        with patch.dict(os.environ, {disk.SETTING: "0", disk.VOLUME_SETTING: ""}), \
                patch.object(disk.os.path, "ismount", return_value=True), \
                patch("host_admission.state_dir", return_value=self.root / "state"), \
                patch("host_admission.log_dir", return_value=self.root / "logs"), \
                patch("remote_build.common_dir", return_value=self.primary / ".git"), \
                patch.object(disk.subprocess, "Popen") as scan:
            disk.automatic(self.worktree)
            scan.assert_not_called()
            os.environ[disk.SETTING] = "1"
            disk.automatic(self.worktree)
            scan.assert_not_called()
            os.environ[disk.VOLUME_SETTING] = str(self.root)
            disk.automatic(self.worktree)
            disk.automatic(self.worktree)
            scan.assert_called_once()
            self.assertIn("--automatic-current", scan.call_args.args[0])
            self.assertEqual(scan.call_args.args[0][:2], ["/usr/sbin/taskpolicy", "-b"])

    def test_linked_worktree_inherits_the_primary_switch(self):
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-C", str(self.primary)]
        subprocess.run([*git, "init", "-q"], check=True)
        subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "base"], check=True)
        linked = self.root / "linked"
        subprocess.run([*git, "worktree", "add", "-q", "--detach", str(linked)], check=True)
        (self.primary / ".svc.env.local").write_text(f"{disk.SETTING}=1\n")
        with patch.dict(os.environ):
            os.environ.pop(disk.SETTING, None)
            self.assertEqual(disk.local_setting(disk.SETTING, linked), "1")
            (linked / ".svc.env.local").write_text(f"{disk.SETTING}=0\n")
            self.assertEqual(disk.local_setting(disk.SETTING, linked), "0")

    def test_automatic_log_summary_and_bounded_history(self):
        cache = self.cache()
        keep = self.worktree / "build-output/checks/evidence"
        keep.mkdir(parents=True)
        result = self.run_reclaim()
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            disk.print_result(result, summary_only=True, apply=True)
        self.assertIn("已回收", output.getvalue())
        self.assertIn(str(cache), output.getvalue())
        self.assertNotIn(str(keep.parent), output.getvalue())
        logs = self.root / "logs"
        logs.mkdir()
        log = logs / "build-disk.log"
        log.write_bytes(b"x" * disk.LOG_LIMIT)
        def invoke(*args, **kwargs):
            disk.print_result(result, summary_only=True, apply=True)
        with patch.dict(os.environ, {disk.SETTING: "1"}), \
                patch("host_admission.state_dir", return_value=self.root / "state"), \
                patch("host_admission.log_dir", return_value=logs), \
                patch.object(sys, "argv", ["build_disk", "--automatic-current", str(self.worktree)]), \
                patch.object(disk, "invocation", side_effect=invoke):
            disk.main()
        self.assertLess(log.stat().st_size, disk.LOG_LIMIT)
        self.assertIn(str(cache), log.read_text())
        self.assertNotIn(str(keep.parent), log.read_text())

    def test_quarantine_rechecks_contents_and_restores_changed_directory(self):
        from build_tree import remove_unchanged_tree
        cache = self.cache()
        def changed(path):
            if path != cache:
                (path / "evidence.png").write_bytes(b"new proof")
                return False
            return True
        with self.assertRaises(RuntimeError):
            remove_unchanged_tree(cache, changed)
        self.assertEqual((cache / "evidence.png").read_bytes(), b"new proof")

    def test_orphan_temp_preserves_live_owner_and_evidence(self):
        for name in (self.worktree.name, 'deleted-worktree'):
            path = self.temp / name / 'velune-ios-native.ABCDEF'
            path.mkdir(parents=True)
            file = path / 'rust-licenses.txt'
            file.write_text('generated')
            stamp = time.time() - 10 * 86400
            os.utime(file, (stamp, stamp))
            os.utime(path, (stamp, stamp))
        evidence = path.parent / 'acceptance'
        evidence.mkdir()
        (evidence / 'shot.png').write_bytes(b'proof')
        self.run_reclaim(apply=True)
        self.assertFalse(path.exists())
        self.assertTrue(evidence.exists())
        self.assertTrue((self.temp / self.worktree.name / path.name).exists())


if __name__ == '__main__':
    unittest.main()
