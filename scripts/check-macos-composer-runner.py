#!/usr/bin/env python3
import contextlib
import importlib.util
import io
import json
import plistlib
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('macos_composer', Path(__file__).with_name('check-macos-composer.py'))
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class NativeCheckRunnerChecks(unittest.TestCase):
    def run_fixture(self, check, *, first_exit=0, reopen_exit=0, extra=(), repeat_default=False, local=False):
        with tempfile.TemporaryDirectory(prefix='velune-native-runner-') as temporary:
            root = Path(temporary)
            app = runner.app_bundle_path(root, 'dev') if local else root / 'Fixture.app'
            executable = app / 'Contents/MacOS/Fixture'
            executable.parent.mkdir(parents=True)
            (app / 'Contents/Info.plist').write_bytes(plistlib.dumps({'CFBundleExecutable': 'Fixture'}))
            executable.write_text(f'''#!/usr/bin/env python3
import json, os, pathlib, sys
output = pathlib.Path(os.environ['VELUNE_CHECK_OUTPUT'])
assert pathlib.Path(sys.argv[0]).stat().st_dev == pathlib.Path('/private/tmp').stat().st_dev
assert pathlib.Path.cwd() == output.parent.resolve()
assert pathlib.Path.cwd().stat().st_dev == pathlib.Path('/private/tmp').stat().st_dev
state = pathlib.Path(os.environ['VELUNE_COMPOSER_CHECK_HOME']) / 'saved.json'
state.parent.mkdir(parents=True, exist_ok=True)
reopen = any(flag in sys.argv for flag in ['--composer-check-reopen', '--experience-reopen'])
if reopen:
    saved = json.loads(state.read_text())
    assert saved['pid'] != os.getpid()
    try:
        os.kill(saved['pid'], 0)
    except ProcessLookupError:
        pass
    else:
        raise AssertionError('first process must have exited before reopening')
    assert saved['text'] == 'durable synthetic draft'
    (output / 'worker-reopen.txt').write_text('reopened in a new process')
    sys.exit({reopen_exit})
state.write_text(json.dumps(dict(pid=os.getpid(), text='durable synthetic draft')))
(output / 'worker-first.txt').write_text('saved')
sys.exit({first_exit})
''')
            executable.chmod(0o700)
            output = root / 'output'
            real_run = runner.subprocess.run
            lock = root / 'build-output/build-state/locks/macos.lock'
            original = runner.digest(executable)

            def run(command, **kwargs):
                if command[0] == '/usr/bin/codesign':
                    self.assertEqual(command[command.index('--sign') + 1], 'A' * 40)
                    if local:
                        with runner.FileLock(lock, blocking=False):
                            self.assertEqual(runner.digest(Path(command[-1]) / 'Contents/MacOS/Fixture'), original)
                    return runner.subprocess.CompletedProcess(command, 0)
                if command[0] == '/bin/cp':
                    if local:
                        with self.assertRaises(BlockingIOError), runner.FileLock(lock, blocking=False):
                            pass
                    result = real_run([command[0], '-R', *command[2:]], **kwargs)
                    if local:
                        executable.write_text('new build')
                    return result
                return real_run(command, **kwargs)

            argv = ['check-macos-composer.py', check, *extra]
            if not local:
                argv.extend(['--app', str(app)])
            if not repeat_default:
                argv.extend(['--output', str(output)])
            with patch.object(sys, 'argv', argv), patch.object(runner, 'validate_bundle', return_value={'executable': 'Fixture'}), \
                    patch.object(runner, 'signing_identity', return_value='A' * 40), \
                    patch.object(runner, 'ROOT', root), patch.object(runner.subprocess, 'run', side_effect=run), \
                    contextlib.redirect_stdout(io.StringIO()) as stdout:
                status = runner.main()
                if repeat_default:
                    first = Path(stdout.getvalue().splitlines()[0].removeprefix('Evidence: '))
                    saved = (first / 'receipt.json').read_bytes()
                    stdout.seek(0)
                    stdout.truncate()
                    self.assertEqual(runner.main(), 0)
                    second = Path(stdout.getvalue().splitlines()[0].removeprefix('Evidence: '))
                    self.assertEqual(first.parent, second.parent)
                    self.assertNotEqual(first, second)
                    self.assertEqual((first / 'receipt.json').read_bytes(), saved)
                    self.assertTrue((first / 'native.log').is_file())
                    output = second
            files = {path.name: path.read_text() for path in output.iterdir()}
            receipt = json.loads(files['receipt.json'])
            self.assertFalse(Path(receipt['runtimeApp']).exists(), "Check.app escaped temporary cleanup")
            self.assertEqual(receipt['executableSHA256'], original)
            return status, receipt, files

    @unittest.skipUnless(sys.platform == 'darwin', 'macOS sandbox')
    def test_external_mcp_fixture_can_only_listen_in_its_private_ipc_directory(self):
        with tempfile.TemporaryDirectory(prefix='ipc-') as temporary:
            root = Path(temporary)
            ipc = root / 'library-mcp/ipc'
            ipc.mkdir(parents=True, mode=0o700)
            probe = ("import socket,sys; s=socket.socket(socket.AF_UNIX); "
                     "s.bind(sys.argv[-1]); s.listen()")
            for flag, path, allowed in [
                ('--check-wave3a-tools', ipc / 'own.sock', True),
                ('--check-wave3a-tools', root / 'other.sock', False),
                ('--check-editor', ipc / 'editor.sock', False),
            ]:
                # Relative paths fit in sockaddr_un even for long worktree names.
                command = runner.offline_command(root, sys.executable, ['-B', '-c', probe, flag, str(path.relative_to(root))])
                response = runner.subprocess.run(command, cwd=root, capture_output=True, text=True)
                if allowed:
                    self.assertEqual(response.returncode, 0, response.stderr)
                else:
                    self.assertNotEqual(response.returncode, 0)
                    self.assertIn('PermissionError', response.stderr)

    @unittest.skipUnless(sys.platform == 'darwin', 'uses Darwin file locking')
    def test_only_snapshot_copy_holds_the_worktree_lock(self):
        status, receipt, _ = self.run_fixture('editor', local=True)
        self.assertEqual(status, 0)
        self.assertEqual(receipt['backgroundExecutableSHA256'], receipt['executableSHA256'])

    def test_owned_state_is_reopened_only_after_first_process_exits(self):
        for check in ('ownership', 'experience'):
            with self.subTest(check=check):
                status, receipt, files = self.run_fixture(check)
                self.assertEqual(status, 0)
                self.assertIn('worker-reopen.txt', files, 'the persisted state must be consumed in a second process')
                self.assertEqual([phase['exitCode'] for phase in receipt['phases']], [0, 0])
                self.assertNotEqual(receipt['phases'][0]['pid'], receipt['phases'][1]['pid'])

    def test_explicit_output_cannot_reuse_or_redirect_an_evidence_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            directory = root / 'existing'
            directory.mkdir()
            link = root / 'link'
            link.symlink_to(root / 'missing')
            file = root / 'file'
            file.write_text('keep')
            empty = root / 'empty'
            empty.mkdir()
            (directory / 'receipt.json').write_text('first')
            for path in (empty, file, link, directory):
                with self.subTest(path=path), patch.object(runner, 'validate_bundle'), \
                        patch.object(runner, 'run_check') as run, contextlib.redirect_stderr(io.StringIO()), \
                        patch.object(sys, 'argv', ['check', 'editor', '--output', str(path)]):
                    with self.assertRaises(SystemExit) as error:
                        runner.main()
                    self.assertEqual(error.exception.code, 2)
                    run.assert_not_called()
            self.assertEqual((directory / 'receipt.json').read_text(), 'first')
            self.assertEqual(file.read_text(), 'keep')
            self.assertFalse(link.exists())

    def test_default_output_retains_both_runs(self):
        status, receipt, files = self.run_fixture('telemetry-shutdown', repeat_default=True)
        self.assertEqual(status, 0)
        self.assertIn('native.log', files)
        self.assertLess(receipt['preparationSeconds'], receipt['elapsedSeconds'])
        self.assertLess(receipt['phases'][0]['elapsedSeconds'], receipt['elapsedSeconds'])

    def test_reopen_failure_is_not_hidden_by_successful_save(self):
        status, receipt, files = self.run_fixture('ownership', reopen_exit=9)
        self.assertEqual(status, 9)
        self.assertEqual(receipt['exitCode'], 9)
        self.assertIn('reopen.log', files)

    def test_failed_save_never_starts_reopen(self):
        status, receipt, files = self.run_fixture('experience', first_exit=7)
        self.assertEqual(status, 7)
        self.assertNotIn('worker-reopen.txt', files)
        self.assertEqual(receipt['exitCode'], 7)

    def test_child_open_does_not_start_ownership_reopen(self):
        status, receipt, files = self.run_fixture('ownership', extra=('--child-open',))
        self.assertEqual(status, 0)
        self.assertNotIn('worker-reopen.txt', files)
        self.assertEqual(len(receipt['phases']), 1)

    def test_child_open_rejects_a_mislabeled_check_before_bundle_access(self):
        for check in ('fork', 'aggregated-list', 'experience', 'fork-send'):
            with self.subTest(check=check), \
                    patch.object(sys, 'argv', ['check-macos-composer.py', check, '--child-open']), \
                    patch.object(runner, 'validate_bundle', side_effect=AssertionError('bundle accessed before argument rejection')), \
                    contextlib.redirect_stderr(io.StringIO()) as error:
                with self.assertRaises(SystemExit) as rejected:
                    runner.main()
                self.assertEqual(rejected.exception.code, 2)
                self.assertIn('--child-open requires ownership', error.getvalue())


if __name__ == '__main__':
    unittest.main()
