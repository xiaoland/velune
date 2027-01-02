#!/usr/bin/env python3
import importlib.util
import os
import plistlib
import shutil
import tempfile
import unittest
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import macos_acceptance
import macos_slots

spec = importlib.util.spec_from_file_location('macos_dev', Path(__file__).with_name('macos-dev.py'))
launcher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(launcher)


class RuntimeCopyTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.source = Path(self.temp.name) / 'Source.app'
        self.runtime = Path(self.temp.name) / 'Runtime.app'
        helpers = self.source / 'Contents/Resources'
        helpers.mkdir(parents=True)
        helper = helpers / 'supervisor'
        helper.write_bytes(b'one\n')
        helper.chmod(0o755)
        (helpers / 'alias').symlink_to('supervisor')
        shutil.copytree(self.source, self.runtime, symlinks=True)

    def test_matches_unchanged_copy(self):
        self.assertTrue(launcher.same_bundle_contents(self.source, self.runtime))

    def test_different_helper_or_permissions_miss(self):
        helper = self.runtime / 'Contents/Resources/supervisor'
        helper.chmod(0o644)
        self.assertFalse(launcher.same_bundle_contents(self.source, self.runtime))
        helper.chmod(0o755)
        helper.write_bytes(b'two\n')
        self.assertFalse(launcher.same_bundle_contents(self.source, self.runtime))

    def test_extra_entry_or_different_link_misses(self):
        directory = self.runtime / 'Contents/Resources'
        extra = directory / 'extra'
        extra.mkdir()
        self.assertFalse(launcher.same_bundle_contents(self.source, self.runtime))
        extra.rmdir()
        link = directory / 'alias'
        link.unlink()
        link.symlink_to('./supervisor')
        self.assertFalse(launcher.same_bundle_contents(self.source, self.runtime))


class PreviewIdentityTests(unittest.TestCase):
    def setUp(self):
        self.app = {'pid': 123, 'launchedAt': 1000.0}
        self.receipt = dict(self.app, home='/tmp/synthetic', source='/tmp/Dev.app',
                            profile='dev', sourceFingerprint='sha256:synthetic')
        self.marker = {'schemaVersion': 1, 'purpose': 'development', 'scope': 'scope'}

    def reuse(self, preview):
        with patch.object(launcher, 'read_private_json', return_value=self.marker):
            return launcher.reuse(self.app, self.receipt, Path('/tmp/synthetic'),
                                  'scope', Path('/tmp/Dev.app'), 'dev', 'sha256:synthetic', preview)

    def test_old_receipt_remains_normal(self):
        self.assertTrue(self.reuse(False)['reused'])
        with self.assertRaises(launcher.LauncherError):
            self.reuse(True)

    def test_preview_never_reused_as_normal(self):
        self.receipt['preview'] = True
        self.assertTrue(self.reuse(True)['reused'])
        with self.assertRaises(launcher.LauncherError):
            self.reuse(False)

    def test_invalid_mode_rejected_before_any_launch(self):
        with self.assertRaises(launcher.LauncherError):
            launcher.start(preview='--arbitrary-argument')


class RestartTests(unittest.TestCase):
    def test_other_build_is_stale(self):
        app = {'pid': 123, 'launchedAt': 1000.0}
        receipt = dict(app, home='/tmp/synthetic', source='/tmp/Dev.app', profile='dev', sourceFingerprint='sha256:old')
        with self.assertRaises(launcher.StaleInstance):
            launcher.reuse(app, receipt, Path('/tmp/synthetic'), 'scope', Path('/tmp/Dev.app'), 'dev', 'sha256:new')

    def test_unmatched_instance_is_not_stale(self):
        app = {'pid': 123, 'launchedAt': 1000.0}
        matched = dict(app, home='/tmp/synthetic', source='/tmp/Dev.app', profile='dev', sourceFingerprint='sha256:old')
        marker = dict(schemaVersion=1, purpose='development', scope='scope')
        with patch.object(launcher, 'read_private_json', return_value=marker):
            def reuse(receipt):
                return launcher.reuse(app, receipt, Path('/tmp/synthetic'), 'scope', Path('/tmp/Dev.app'), 'dev', 'sha256:old')
            self.assertTrue(reuse(matched)['reused'], 'the complete matching fixture must be admissible')
            for receipt in (dict(matched, pid=124), dict(matched, launchedAt=1001.0),
                            dict(matched, home='/tmp/another-synthetic-home'), None):
                with self.subTest(receipt=receipt):
                    with self.assertRaisesRegex(launcher.LauncherError, '没有匹配的 PID／出生时间／开发目录记录') as rejected:
                        reuse(receipt)
                    self.assertIs(type(rejected.exception), launcher.LauncherError,
                                  'an unmatched instance must never authorize stale-instance restart')

    def test_restart_quits_only_a_stale_instance(self):
        calls = []
        def start(*args, **kwargs):
            calls.append('start')
            if calls.count('start') == 1:
                raise launcher.StaleInstance('stale')
            return {'status': 'running', 'pid': 2}
        with patch.object(launcher, 'start', side_effect=start), \
                patch.object(launcher, 'stop', side_effect=lambda *a, **k: calls.append('stop') or {'pid': 1}):
            result = launcher.restart()
        self.assertEqual(calls, ['start', 'stop', 'start'])
        self.assertTrue(result['restarted'])
        calls.clear()
        with patch.object(launcher, 'start', side_effect=launcher.LauncherError('ambiguous')), \
                patch.object(launcher, 'stop', side_effect=lambda *a, **k: calls.append('stop')):
            with self.assertRaises(launcher.LauncherError):
                launcher.restart()
        self.assertEqual(calls, [])

    def test_admitted_restart_builds_in_tree_instead_of_queueing_behind_itself(self):
        # 12-24: svc run run-macos-dev held the agent lane while its `svc run build-macos` job waited for that lane.
        for lease, expected in (('run-macos-dev', 'bash'), (None, 'svc')):
            with self.subTest(lease=lease):
                environment = {k: v for k, v in os.environ.items() if k != 'VELUNE_ADMISSION_LEASE'}
                if lease:
                    environment['VELUNE_ADMISSION_LEASE'] = lease
                with patch.dict(os.environ, environment, clear=True), \
                        patch.object(launcher.subprocess, 'run', return_value=SimpleNamespace(returncode=0)) as run, \
                        patch.object(launcher, 'start', return_value={'status': 'running', 'pid': 2}):
                    launcher.restart(build=True)
                self.assertEqual(run.call_args.args[0][0], expected)


class RecycledSlotTests(unittest.TestCase):
    def setUp(self):
        # Match the canonical bundle path returned by launcher.paths().
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.enterContext(patch.object(launcher.common, "user_home", return_value=self.root))
        self.enterContext(patch.object(macos_slots, "running_slots", return_value=set()))

    def stage(self, workspace):
        app = launcher.common.app_bundle_path(workspace, "dev")
        executable = app / "Contents/MacOS/VeluneDev"
        executable.parent.mkdir(parents=True)
        executable.touch(mode=0o700)
        info = launcher.common.stamp({}, workspace, "development")
        (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
        return app, info

    def populate_slots(self):
        paths = [self.root / f"worktree-{index}" for index in range(4)]
        for workspace in paths:
            workspace.mkdir()
        app, info = self.stage(paths[0])
        for workspace in paths[1:3]:
            launcher.common.identity(workspace, "development")
        return paths, app, info

    def test_old_running_owner_blocks_start_of_recycled_slot(self):
        old, new = self.root / "old", self.root / "new"
        old.mkdir()
        new.mkdir()
        old_context = launcher.common.identity(old, "development")["context"]
        old.rmdir()
        _, info = self.stage(new)
        self.assertEqual(info["CFBundleIdentifier"], old_context["bundleIdentifier"])
        old_process = {"pid": 123, "bundlePath": "/private/tmp/old/Velune Dev.app"}
        inspection = dict(applications=[], sameIdentityApplications=[old_process])
        with patch.object(launcher, "local_development_home", return_value=self.root / "home"), \
             patch.object(launcher, "verify_signature"), \
             patch.object(launcher, "inspect", return_value=inspection), \
             patch.object(launcher, "clone_bundle") as clone, patch.object(launcher, "native") as native:
            status = launcher.status(new)
            self.assertEqual(status["status"], "identityConflict")
            self.assertEqual(status["sameIdentityApplications"], [old_process])
            with self.assertRaisesRegex(launcher.LauncherError, "存在其它路径的同身份应用"):
                launcher.start(new)
            clone.assert_not_called()
            native.assert_not_called()

    def test_evicted_worktree_must_rebuild_before_start(self):
        (first, _, _, newcomer), _, info = self.populate_slots()
        context = launcher.common.identity(newcomer, "development")["context"]
        self.assertEqual(context["bundleIdentifier"], info["CFBundleIdentifier"])
        with patch.object(launcher, "local_development_home", return_value=self.root / "home"), \
             patch.object(launcher, "native") as native:
            with self.assertRaisesRegex(ValueError, "槽位已变化.*重新构建"):
                launcher.start(first)
            native.assert_not_called()

    def test_start_refreshes_the_slot_for_later_idle_eviction(self):
        (first, second, _, newcomer), app, info = self.populate_slots()
        expected_eviction = launcher.common.identity(second, "development", allocate=False)["bundleIdentifier"]
        executable = app / "Contents/MacOS/VeluneDev"
        application = dict(pid=123, launchedAt=1000.0, bundleIdentifier=info["CFBundleIdentifier"],
                           bundlePath=str(app), executablePath=str(executable))
        with patch.object(launcher, "local_development_home", return_value=self.root / "home"), \
             patch.object(launcher, "paths", return_value=(app.parent, app, app.parent / "instance.json")), \
             patch.object(launcher, "verify_signature"), \
             patch.object(launcher.common, "require_gui_location"), \
             patch.object(launcher, "inspect", return_value=dict(applications=[], sameIdentityApplications=[])), \
             patch.object(launcher, "native", return_value=dict(application=application, reused=False)):
            self.assertEqual(launcher.start(first)["status"], "running")

        self.assertEqual(launcher.common.identity(newcomer, "development")["bundleIdentifier"], expected_eviction)
        self.assertEqual(launcher.common.identity(first, "development", allocate=False)["bundleIdentifier"],
                         info["CFBundleIdentifier"])


class AcceptanceLifetimeTests(unittest.TestCase):
    def test_application_metadata_accepts_tmp_alias_for_the_same_bundle(self):
        with tempfile.TemporaryDirectory(dir=launcher.common.DEVELOPMENT_TEMP) as directory:
            bundle = Path(directory) / 'Velune Dev.app'
            executable = bundle / 'Contents/MacOS/VeluneDev'
            executable.parent.mkdir(parents=True)
            executable.touch()
            metadata = {'pid': 123, 'launchedAt': 1000.0, 'bundleIdentifier': 'development',
                        'bundlePath': str(bundle).removeprefix('/private'),
                        'executablePath': str(executable).removeprefix('/private')}
            context = {'bundleIdentifier': 'development', 'executable': executable.name}
            self.assertEqual(launcher.application_metadata(metadata, bundle, context)['bundlePath'], str(bundle))

    def test_internal_runtime_is_used_for_new_launches_and_legacy_can_be_observed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            workspace = root / 'workspace'
            previous = workspace / 'build-output/development/macos/Velune Dev.app'
            previous.mkdir(parents=True)
            with patch.object(launcher.common, 'DEVELOPMENT_TEMP', root / 'system-volume'):
                runtime = launcher.paths(workspace)[1]
                self.assertTrue(runtime.is_relative_to(launcher.common.DEVELOPMENT_TEMP))
                self.assertEqual(launcher.existing_paths(workspace)[1], previous)
                runtime.mkdir(parents=True)
                self.assertEqual(launcher.existing_paths(workspace)[1], runtime)

    def test_gui_runtime_does_not_inherit_external_temp_paths(self):
        external = {key: "/tmp/external-fixture" for key in ("TMPDIR", "TMP", "TEMP")}
        with tempfile.TemporaryDirectory(dir=launcher.common.DEVELOPMENT_TEMP) as directory, \
             patch.dict(launcher.os.environ, external):
            home = Path(directory)
            scope = launcher.common.worktree_scope(home)
            environment = launcher.launch_environment(home, scope, None)
            for key in external:
                self.assertEqual(Path(environment[key]), home / "tmp")
            self.assertTrue((home / "tmp").is_dir())

    def test_acceptance_check_uses_internal_working_directory(self):
        with tempfile.TemporaryDirectory(dir=launcher.common.DEVELOPMENT_TEMP) as directory:
            home = Path(directory).resolve()
            receipt = {"pid": 42, "home": str(home), "bundlePath": str(home / "Velune Dev.app")}
            command = ["/bin/sh", "-ec", 'test "$PWD" = "$VELUNE_ACCEPTANCE_HOME"']
            self.assertEqual(macos_acceptance.run_check(command, launcher.ROOT, receipt, []), 0)
            if launcher.ROOT.stat().st_dev != home.stat().st_dev:
                external = launcher.ROOT / "scripts/admit"
                with self.assertRaisesRegex(ValueError, "系统数据卷"):
                    macos_acceptance.run_check([str(external)], launcher.ROOT, receipt, [])

    def test_second_acceptance_cannot_take_over_a_live_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory).resolve()
            lock = workspace / "build-output/build-state/locks/macos-acceptance.lock"
            with launcher.FileLock(lock), patch.object(launcher, "start") as start:
                with self.assertRaisesRegex(launcher.LauncherError, "已有正在运行的 Mac GUI 验收"):
                    macos_acceptance.run_acceptance(launcher, workspace, "dev", None, None, False, ["--", "true"])
                start.assert_not_called()

    def test_stop_will_not_quit_a_replacement_for_the_owned_pid(self):
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory).resolve()
            bundle = workspace / 'Velune Dev.app'
            bundle.mkdir()
            owned = dict(bundlePath=str(bundle), pid=123, launchedAt=1000.0)
            replacement = dict(owned, launchedAt=1001.0)
            with patch.object(launcher, "existing_paths", return_value=(workspace, bundle, workspace / 'instance.json')), \
                 patch.object(launcher, "validated_bundle"), \
                 patch.object(launcher, "inspect", return_value=dict(applications=[replacement], sameIdentityApplications=[])), \
                 patch.object(launcher, "native") as native:
                with self.assertRaisesRegex(launcher.LauncherError, "当前进程与本次验收的启动身份不同"):
                    launcher.stop(workspace, expected=owned)
                native.assert_not_called()

    def test_manual_receipt_does_not_authorize_automatic_cleanup(self):
        with patch.object(launcher, "lifecycle_lock", return_value=nullcontext()), \
             patch.object(launcher, "read_private_json", return_value={"pid": 123}), \
             patch.object(launcher, "read_receipt") as read:
            self.assertIsNone(macos_acceptance.old_acceptance(launcher, launcher.ROOT))
            read.assert_not_called()

    def test_startup_failure_still_releases_the_recorded_instance(self):
        receipt = dict(pid=123, launchedAt=1000.0, bundlePath="/Example.app", finishedLaunching=False)
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory).resolve()
            with patch.object(launcher, "local_development_home", return_value=workspace / "home"), \
                 patch.object(macos_acceptance, "old_acceptance", return_value=None), \
                 patch.object(launcher, "start", return_value=receipt), \
                 patch.object(launcher, "native", side_effect=launcher.LauncherError("启动未就绪")), \
                 patch.object(macos_acceptance, "run_check") as check, \
                 patch.object(macos_acceptance, "release") as release:
                with self.assertRaisesRegex(launcher.LauncherError, "启动未就绪"):
                    macos_acceptance.run_acceptance(launcher, workspace, "dev", None, workspace / "home", False, ["--", "true"])
                check.assert_not_called()
                release.assert_called_once_with(launcher, workspace, "dev", receipt)

    def test_recovery_does_not_remove_a_replacement_receipt_or_home(self):
        owned = dict(pid=123, launchedAt=1000.0, home="/private/tmp/velune-acceptance-owned",
                     temporaryHome=True, managedAcceptance=True)
        with patch.object(launcher, "stop"), \
             patch.object(launcher, "lifecycle_lock", return_value=nullcontext()), \
             patch.object(launcher, "read_private_json", return_value=dict(owned, launchedAt=1001.0)), \
             patch.object(macos_acceptance, "remove_home") as remove:
            with self.assertRaisesRegex(launcher.LauncherError, "已被另一实例替换"):
                macos_acceptance.release(launcher, launcher.ROOT, "dev", owned)
            remove.assert_not_called()


if __name__ == '__main__':
    unittest.main()
