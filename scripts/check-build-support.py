#!/usr/bin/env python3
"""Exercise build output and provenance promises with small isolated inputs."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('support', Path(__file__).with_name('build-support.py'))
support = importlib.util.module_from_spec(spec)
spec.loader.exec_module(support)


class BuildSupportChecks(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='velune-build-support-')
        self.root = Path(self.temporary.name)
    def tearDown(self):
        self.temporary.cleanup()

    def test_source_archive_stays_clean_after_managed_run(self):
        scripts = self.root / 'scripts'
        scripts.mkdir()
        original_scripts = Path(support.__file__).parent
        for name in ('build-support.py', 'build_lock.py', 'build_source.py', 'macos_identity.py'):
            (scripts / name).write_bytes((original_scripts / name).read_bytes())
        source = scripts / 'build_lock.py'
        manifest = {
            'source_commit': 'a' * 40,
            'source_tag': 'v0.0.0-test',
            'source_tree_sha256': support.source_tree_digest(self.root),
        }
        (self.root / 'SOURCE-ARCHIVE.json').write_text(json.dumps(manifest))

        # Write local caches even with Xcode Python or inherited Python settings.
        python = [sys.executable, '-E', '-X', 'pycache_prefix=']
        script = 'scripts/build-support.py'
        provenance = [*python, '-B', script, 'source-provenance']
        cli = [*python, script]
        clean = {'source_commit': manifest['source_commit'], 'source_tag': manifest['source_tag'], 'dirty': False}

        def run(command):
            return json.loads(subprocess.check_output(command, cwd=self.root))

        self.assertEqual(run(provenance), clean)
        managed = [*cli, 'run', '--platform', 'macos', '--profile', 'dev', '--', *cli, 'source-provenance']
        self.assertEqual(run(managed), clean)
        self.assertTrue(list((scripts / '__pycache__').glob('*.pyc')))
        receipt = self.root / 'target/build-state/results/macos-dev-development-success.json'
        self.assertTrue(receipt.is_file())
        self.assertEqual(run(provenance), clean)

        source.write_bytes(source.read_bytes() + b'\n# edited source\n')
        self.assertEqual(run(provenance), {**clean, 'dirty': True})

    def test_stable_generated_inputs_and_selective_prune(self):
        source, destination = self.root/'source', self.root/'destination'
        source.mkdir(); destination.mkdir()
        (source/'New.swift').write_text('new')
        (source/'Bridge.h').write_text('header')
        (destination/'Old.swift').write_text('old')
        (destination/'module.modulemap').write_text('owned by platform')
        support.sync(source, destination, True, ['*.swift'])
        stamp = (destination/'New.swift').stat().st_mtime_ns
        support.sync(source, destination, True, ['*.swift'])
        self.assertEqual((destination/'New.swift').stat().st_mtime_ns, stamp)
        self.assertFalse((destination/'Old.swift').exists())
        self.assertFalse((destination/'Bridge.h').exists())
        self.assertEqual((destination/'module.modulemap').read_text(), 'owned by platform')
    def test_paired_outputs_survive_failure_and_reject_stale_library(self):
        # The fake executable controls a generator boundary, not a fake build
        # cache: actual generation, publication, verification and failure run.
        generator = self.root/'generator'
        generator.write_text('#!'+sys.executable+'\nimport pathlib,sys\na=sys.argv\np=pathlib.Path(a[a.index("--library")+1])\nif p.read_text()=="fail": raise SystemExit(7)\nout=pathlib.Path(a[a.index("--out-dir")+1]);out.mkdir(exist_ok=True)\n(out/"Probe.swift").write_text("same interface")\n')
        generator.chmod(0o755)
        library = self.root/'library'; library.write_text('first')
        directory = self.root/'generated'
        args = argparse.Namespace(library=str(library), language='cs', generator=str(generator), out_dir=str(directory), artifact=None)
        support.bindings(args)
        stamp = (directory/'Probe.swift').stat().st_mtime_ns
        library.write_text('internal implementation change')
        support.bindings(args)
        self.assertEqual((directory/'Probe.swift').stat().st_mtime_ns, stamp)
        support.bindings(args, verify=True)
        library.write_text('fail')
        with self.assertRaises(subprocess.CalledProcessError): support.bindings(args)
        self.assertEqual((directory/'Probe.swift').read_text(), 'same interface')
        with self.assertRaises(ValueError): support.bindings(args, verify=True)

        command = [sys.executable, '-B', support.__file__]
        options = ['--library', str(library), '--language', 'cs', '--generator', str(generator), '--out-dir', str(directory)]
        legacy_console = {**os.environ, 'PYTHONIOENCODING': 'cp1252'}
        failure = subprocess.run([*command, 'verify-bindings', *options], capture_output=True, env=legacy_console)
        self.assertEqual(failure.returncode, 1)
        self.assertIn('构建失败', failure.stderr.decode('utf-8'))
        library.write_text('new build')
        success = subprocess.run([*command, 'bindgen', *options], check=True, capture_output=True, env=legacy_console)
        self.assertIn('绑定已更新', success.stdout.decode('utf-8'))
    def test_packaged_artifact_is_part_of_pair(self):
        directory=self.root/'generated'; directory.mkdir(); (directory/'Probe.swift').write_text('interface')
        artifact=self.root/'packaged.so'; artifact.write_text('paired')
        stamp={'files':{'Probe.swift':support.digest(directory/'Probe.swift')},'artifacts':{str(artifact):support.digest(artifact)}}
        self.assertTrue(support.generated_valid(directory,stamp))
        artifact.write_text('wrong native copy')
        self.assertFalse(support.generated_valid(directory,stamp))
    def test_windows_receipt_detects_a_managed_assembly_change_with_the_same_apphost(self):
        old_root = support.ROOT
        support.ROOT = self.root
        try:
            for profile, output in [('dev', 'windows-dev'), ('release', 'windows')]:
                with self.subTest(profile=profile):
                    app = Path('target') / output / 'Velune'
                    (self.root / app).mkdir(parents=True)
                    executable = app / 'Velune.exe'
                    assembly = app / 'Velune.dll'
                    (self.root / executable).write_text('unchanged apphost')
                    (self.root / assembly).write_text('old managed application')
                    before = support.artifact_identity('windows', profile, ())
                    (self.root / assembly).write_text('new managed application')
                    after = support.artifact_identity('windows', profile, ())
                    self.assertEqual(before[executable.as_posix()], after[executable.as_posix()])
                    self.assertNotEqual(before[assembly.as_posix()], after[assembly.as_posix()])
        finally:
            support.ROOT = old_root

    def test_ios_receipt_tracks_loaded_debug_code_and_release_executable(self):
        old_root, old_state = support.ROOT, support.STATE
        support.ROOT, support.STATE = self.root, self.root/'target/build-state'
        try:
            subprocess.run(['git','init','-q',str(self.root)],check=True)
            bundle='target/ios/Build/Products/Debug-iphonesimulator/Velune.app'
            stub=bundle+'/Velune'; library=bundle+'/Velune.debug.dylib'
            native='target/cross-rust/aarch64-apple-ios-sim/debug/libvelune_bindings.a'
            first={stub:b'fixed Xcode Debug launcher',library:b'first Swift implementation',native:b'native implementation'}
            for name, data in first.items():
                path=self.root/name; path.parent.mkdir(parents=True,exist_ok=True); path.write_bytes(data)
            args=argparse.Namespace(platform='ios',profile='dev',purpose='development',android_native_only=False,command=[sys.executable,'-c','pass'])
            with patch.dict('os.environ',{'PLATFORM_NAME':'iphonesimulator'}):
                self.assertEqual(support.run(args),0)
                before=json.loads((support.STATE/'results/ios-dev.json').read_text())['artifacts']
                changed=b'changed Swift implementation'
                (self.root/library).write_bytes(changed)
                self.assertEqual(support.run(args),0)
                after=json.loads((support.STATE/'results/ios-dev.json').read_text())['artifacts']
            self.assertNotEqual(before,after,'A fixed Debug launcher must not hide changed loaded Swift code')
            self.assertEqual(before,{name:hashlib.sha256(data).hexdigest() for name,data in first.items()})
            self.assertEqual(after,{**before,library:hashlib.sha256(changed).hexdigest()})

            # Release embeds Swift code in the executable and has no debug dylib.
            release={
                'target/ios/Build/Products/Release-iphoneos/Velune.app/Velune':b'release executable',
                'target/cross-rust/aarch64-apple-ios/release/libvelune_bindings.a':b'release native implementation',
            }
            for name,data in release.items():
                path=self.root/name; path.parent.mkdir(parents=True,exist_ok=True); path.write_bytes(data)
            args.profile='release'; args.command.append('iphoneos')
            self.assertEqual(support.run(args),0)
            receipt=json.loads((support.STATE/'results/ios-release.json').read_text())
            self.assertEqual(receipt['artifacts'],{name:hashlib.sha256(data).hexdigest() for name,data in release.items()})
            self.assertTrue(receipt['current'])
        finally:
            support.ROOT, support.STATE = old_root, old_state
    def test_changed_input_cannot_publish_current_success(self):
        old_root, old_state = support.ROOT, support.STATE
        support.ROOT, support.STATE = self.root, self.root/'target/build-state'
        try:
            subprocess.run(['git','init','-q',str(self.root)],check=True)
            source=self.root/'app/mac/Probe.swift'; source.parent.mkdir(parents=True); source.write_text('before')
            args=argparse.Namespace(platform='macos',profile='dev',purpose='development',
                                    android_native_only=False, reuse_macos_dev=False,rebuild=False,command=[sys.executable,'-c','pass'])
            self.assertEqual(support.run(args),0)
            result = support.STATE/'results/macos-dev-development.json'
            successful_result = support.STATE/'results/macos-dev-development-success.json'
            success=successful_result.read_bytes()
            args.command=[sys.executable,'-c',f'from pathlib import Path; Path({str(source)!r}).write_text("after")']
            self.assertEqual(support.run(args),3)
            self.assertEqual(successful_result.read_bytes(),success)
            self.assertFalse(json.loads(result.read_text())['current'])
            args.command=[sys.executable,'-c',f'from pathlib import Path; p=Path({str(source)!r}); old=p.read_bytes(); p.write_bytes(b"temporary edit"); p.write_bytes(old)']
            self.assertEqual(support.run(args),3, 'Restored bytes must not hide a source edit during compilation')
        finally:
            support.ROOT, support.STATE = old_root, old_state

    def test_macos_doctor_requires_current_inputs_and_the_recorded_bundle(self):
        from macos_identity import app_bundle_path, stamp

        state = self.root / 'target/build-state'
        bundle = app_bundle_path(self.root, 'dev')
        executable = bundle / 'Contents/MacOS/VeluneDev'
        bindings = bundle / 'Contents/Frameworks/libvelune_bindings.dylib'
        manifest = bundle / 'Contents/Resources/build-manifest.json'
        for path in (executable, bindings, manifest):
            path.parent.mkdir(parents=True)
        executable.write_text('app'); executable.chmod(0o700)
        bindings.write_text('bindings')
        plist = stamp({}, self.root, 'development')
        provenance = {'source_commit': 'test-revision', 'dirty': False}
        manifest.write_text(json.dumps(dict(provenance, execution_context=plist['VeluneExecutionContext'],
                                            profile='dev', purpose='development')))
        (bundle / 'Contents/Info.plist').write_bytes(plistlib.dumps(plist))
        source = self.root / 'Package.swift'
        source.write_text('original')
        args = argparse.Namespace(platform='macos', profile='dev', purpose='development',
                                  android_native_only=False, reuse_macos_dev=False, rebuild=False, command=[sys.executable, '-c', 'pass'])

        with patch.multiple(support, ROOT=self.root, STATE=state), patch.object(support, 'is_git_checkout', return_value=False):
            self.assertEqual(support.run(args), 0)
            with patch.object(support, 'verify_macos_signature') as codesign, \
                    patch.object(support, 'source_provenance', return_value=provenance) as source_provenance:
                result = support.verify_macos_build('dev')
                self.assertEqual(result['bindingsSHA256'], support.digest(bindings))
                codesign.assert_called_once_with(bundle)
                source_provenance.return_value = dict(provenance, source_commit='later-commit')
                with self.assertRaisesRegex(ValueError, '构建来源与当前工作树不符'):
                    support.verify_macos_build('dev')
                source_provenance.return_value = provenance
                bindings.write_text('another build')
                with self.assertRaisesRegex(ValueError, '产物与构建回执不符'):
                    support.verify_macos_build('dev')
                bindings.write_text('bindings')
                source.write_text('subsequent edit')
                with self.assertRaisesRegex(ValueError, '回执与当前输入不符'):
                    support.verify_macos_build('dev')

    def test_macos_reuse_preserves_build_receipt_and_rebuilds_when_invalidated(self):
        from macos_identity import app_bundle_path, stamp

        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        subprocess.run(['git', '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid',
                        '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null', 'commit',
                        '--allow-empty', '-qm', 'test baseline'], cwd=self.root, check=True)
        (self.root / '.gitignore').write_text('target/\n')
        state = self.root / 'target/build-state'
        source = self.root / 'app/mac/Probe.swift'
        source.parent.mkdir(parents=True)
        source.write_text('before')
        bundle = app_bundle_path(self.root, 'dev')
        plist = stamp({}, self.root, 'development')
        packaged_library = bundle / 'Contents/Frameworks/libvelune_bindings.dylib'
        count = self.root / 'target/count'
        files = {
            bundle / 'Contents/Info.plist': plistlib.dumps(plist),
            bundle / 'Contents/MacOS/VeluneDev': b'executable',
            packaged_library: b'packaged native library',
            bundle.parent / 'binary-sha256.txt': b'recorded hashes',
            self.root / 'target/host-rust/debug/libvelune_bindings.dylib': b'raw native library',
        }

        with patch.multiple(support, ROOT=self.root, STATE=state), \
                patch.object(support, 'macos_dev_inputs', return_value='installed inputs') as inputs, \
                patch.object(support, 'macos_dev_toolchain_matches', return_value=True), \
                patch.object(support, 'verify_macos_signature') as verify_signature:
            manifest = dict(support.source_provenance(), execution_context=plist['VeluneExecutionContext'],
                            profile='dev', purpose='development')
            files[bundle / 'Contents/Resources/build-manifest.json'] = json.dumps(manifest).encode()
            producer = '\n'.join([
                'from pathlib import Path',
                f'count = Path({str(count)!r})',
                "with count.open('a') as output: output.write('build\\n')",
                f'files = {[(str(path), value) for path, value in files.items()]!r}',
                'for name, value in files:',
                '    path = Path(name)',
                '    path.parent.mkdir(parents=True, exist_ok=True)',
                '    path.write_bytes(value)',
                '    path.chmod(0o755)',
            ])
            args = argparse.Namespace(platform='macos', profile='dev', purpose='development',
                                      android_native_only=False, reuse_macos_dev=True, rebuild=False, command=[sys.executable, '-c', producer])
            result = state / 'results/macos-dev-development.json'
            success = state / 'results/macos-dev-development-success.json'

            self.assertEqual(support.run(args), 0)
            first_success = success.read_bytes()
            self.assertEqual(support.run(args), 0)
            self.assertEqual(count.read_text().splitlines(), ['build'])
            self.assertTrue(json.loads(result.read_text())['reused'])
            self.assertEqual(success.read_bytes(), first_success)

            for index, invalidate in enumerate((
                lambda: source.write_text('an edit'),
                lambda: setattr(inputs, 'return_value', 'updated runtime'),
                lambda: packaged_library.write_bytes(b'wrong library'),
                lambda: setattr(verify_signature, 'side_effect', ValueError('invalid seal')),
                lambda: setattr(args, 'rebuild', True),
            ), start=2):
                invalidate()
                self.assertEqual(support.run(args), 0)
                self.assertEqual(len(count.read_text().splitlines()), index)
                self.assertFalse(json.loads(result.read_text()).get('reused', False))
                verify_signature.side_effect = None

    def test_android_build_receipts_follow_the_outputs_of_each_entry_point(self):
        state = self.root / 'target/build-state'
        results = state / 'results'
        library = self.root / 'target/android-native/arm64-v8a/libvelune_bindings.so'
        bindings = self.root / 'target/android-bindings/.velune-bindings.json'
        native_result = results / 'android-native-dev.json'
        native_success = results / 'android-native-dev-success.json'
        apk_result = results / 'android-dev.json'
        apk_success = results / 'android-dev-success.json'
        args = argparse.Namespace(platform='android', profile='dev', purpose='development',
                                  android_native_only=True, command=[sys.executable, '-c', 'pass'])
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        (self.root / 'LICENSE').write_text('original license')
        for path in (library, bindings):
            path.parent.mkdir(parents=True)
            path.write_text('synthetic artifact')

        with patch.multiple(support, ROOT=self.root, STATE=state):
            self.assertEqual(support.run(args), 0)
            native = json.loads(native_result.read_text())
            self.assertEqual(set(native['artifacts']), {
                library.relative_to(self.root).as_posix(),
                bindings.relative_to(self.root).as_posix(),
            })
            self.assertFalse(apk_result.exists())
            bindings.unlink()
            self.assertEqual(support.run(args), 1, 'a missing binding manifest must fail a native build')
            self.assertEqual(json.loads(native_result.read_text())['exit_code'], 1)
            self.assertEqual(json.loads(native_success.read_text()), native)
            bindings.write_text('synthetic artifact')

            args.android_native_only = False
            args.command = [sys.executable, '-c', 'raise SystemExit(17)']
            self.assertEqual(support.run(args), 17)
            failure = json.loads(apk_result.read_text())
            self.assertEqual(failure['exit_code'], 17)
            self.assertEqual(failure['artifacts'], {})
            self.assertFalse(apk_success.exists())

            args.command = [sys.executable, '-c', 'pass']
            self.assertEqual(support.run(args), 1, 'a missing APK must still fail a full build')
            self.assertIn('output-metadata.json', json.loads(apk_result.read_text())['artifact_error'])
            self.assertFalse(apk_success.exists())

            apk_dir = self.root / 'app/android/app/build/outputs/apk/debug'
            apk_dir.mkdir(parents=True)
            (apk_dir / 'app-debug.apk').write_text('synthetic APK')
            (apk_dir / 'output-metadata.json').write_text(json.dumps({
                'variantName': 'debug', 'elements': [{'outputFile': 'app-debug.apk'}],
            }))
            self.assertEqual(support.run(args), 0)
            success = apk_success.read_bytes()
            self.assertIn('app/android/app/build/outputs/apk/debug/app-debug.apk',
                          json.loads(success)['artifacts'])
            args.command = [sys.executable, '-c', 'raise SystemExit(17)']
            self.assertEqual(support.run(args), 17)
            latest_apk_result = apk_result.read_bytes()
            self.assertEqual(apk_success.read_bytes(), success)

            args.android_native_only = True
            args.command = [sys.executable, '-c', 'pass']
            self.assertEqual(support.run(args), 0)
            self.assertEqual(apk_result.read_bytes(), latest_apk_result)
            self.assertEqual(apk_success.read_bytes(), success)
            self.assertEqual(json.loads(native_result.read_text())['artifacts'], native['artifacts'])

            args.command = [sys.executable, '-c', 'from pathlib import Path; Path("LICENSE").write_text("updated")']
            self.assertEqual(support.run(args), 3)
            self.assertEqual(json.loads(native_result.read_text())['changed_inputs'], ['LICENSE'])


if __name__=='__main__': unittest.main()
