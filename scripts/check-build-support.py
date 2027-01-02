#!/usr/bin/env python3
import argparse
import hashlib
import json
import os
import plistlib
import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import build_queue
import build_stages
import macos_build
import macos_identity
import macos_slots
from build_inputs import native_source_identity, source_identity, source_snapshot
from build_source import source_tree_digest
from build_support_fixture import BuildSupportFixture, support


class BuildStageChecks(unittest.TestCase):
    def test_failure_preserves_completed_and_failed_stage_times(self):
        import tempfile
        with tempfile.TemporaryDirectory(prefix="velune-stage-check-") as directory:
            state = Path(directory)
            locations = build_stages.paths(state, "dev", "development")
            locations["log"].parent.mkdir(parents=True)
            locations["log"].write_text(
                '{"name":"rust","start":10,"end":12.5,"status":"ok"}\n'
                '{"name":"bindgen","start":13,"end":14,"status":"failed"}\n'
            )
            locations["rust"].write_text(json.dumps({"status": "miss", "key": "abc", "cargo_started": True, "reason": "测试"}))
            stages, cache = build_stages.macos_receipt(
                state, "dev", "development",
                {**os.environ, "VELUNE_ADMISSION_GATE_S": "1.25", "VELUNE_ADMISSION_WAITED_S": "2.5"},
                0.2, 0.3, extra_queue_seconds=0.4)
            self.assertEqual(stages["queue"]["seconds"], 4.15)
            self.assertEqual(stages["rust"]["seconds"], 2.5)
            self.assertTrue(stages["rust"]["completed"])
            self.assertTrue(stages["bindgen"]["failed"])
            self.assertFalse(stages["swift"]["completed"])
            self.assertEqual(stages["swift"]["seconds"], 0)
            self.assertEqual(cache["key"], "abc")
            self.assertTrue(cache["cargo_started"])

class BuildSupportChecks(BuildSupportFixture):
    def setUp(self):
        super().setUp()
        isolated_home = patch.object(macos_identity, 'user_home', return_value=self.root)
        isolated_home.start()
        self.addCleanup(isolated_home.stop)
        self.enterContext(patch.object(macos_slots, 'running_slots', return_value=set()))

    def queued_reuse_args(self):
        return argparse.Namespace(platform="macos", profile="dev", android_native_only=False)

    def write_queued_reuse_record(self, identity="same"):
        state = self.root / "queue"
        directory = state / "requests"
        directory.mkdir(parents=True)
        (directory / "request.json").write_text(json.dumps({
            "id": "request", "state": "waiting", "identity": identity
        }))
        return state

    def test_reuse_probe_reports_success_to_the_registered_request(self):
        state = self.write_queued_reuse_record()
        environment = {"VELUNE_BUILD_QUEUE_ID": "request", "VELUNE_BUILD_QUEUE_DIR": str(state)}
        with patch.dict(os.environ, environment), patch.object(support, "managed_snapshot", return_value={}),                 patch.object(support, "snapshot_identity", return_value="same"),                 patch.object(support, "run", return_value=0) as run:
            self.assertEqual(support.reuse_probe(self.queued_reuse_args()), 0)
            self.assertEqual(os.environ["VELUNE_BUILD_QUEUE_ID"], "request")
        run.assert_called_once()
        record = build_queue.load_request(state, "request")
        self.assertEqual(record["state"], "done")
        self.assertEqual(record["reason"], "reused-before-admission")

    def test_reuse_probe_rejects_input_that_changed_while_queued(self):
        state = self.write_queued_reuse_record(identity="requested")
        environment = {"VELUNE_BUILD_QUEUE_ID": "request", "VELUNE_BUILD_QUEUE_DIR": str(state)}
        with patch.dict(os.environ, environment), patch.object(support, "managed_snapshot", return_value={}),                 patch.object(support, "snapshot_identity", return_value="current"),                 patch.object(support, "run", return_value=0) as run:
            self.assertEqual(support.reuse_probe(self.queued_reuse_args()), 3)
        run.assert_not_called()
        record = build_queue.load_request(state, "request")
        self.assertEqual(record["state"], "stale")
        self.assertEqual(record["exit"], 3)

    def test_macos_swiftpm_retains_linker_flags_and_only_maps_clang(self):
        directory = self.root.resolve() / "work tree"
        directory.mkdir()
        path = directory / "build parameters.json"
        params = {"activeRunDestination": {"targetArchitecture": "arm64"},
                  "overrides": {"synthesized": {"table": {"OTHER_LDFLAGS": "-lvelune_bindings"}}}}
        path.write_text(json.dumps(params))
        cache = self.root / "shared cache"
        env = dict(os.environ, VELUNE_MAC_CAS=str(cache), VELUNE_SWBUILD=sys.executable)
        bridge = Path(support.__file__).with_name("macos-swbuild.py")
        result = subprocess.run([sys.executable, str(bridge), "-c", "import sys; print(sys.argv[2])",
                                 "--buildParametersFile", str(path)], env=env, cwd=directory,
                                text=True, capture_output=True, check=True)
        self.assertEqual(result.stdout.strip(), str(path))
        actual = json.loads(path.read_text())
        settings = actual["overrides"]["synthesized"]["table"]
        self.assertEqual(settings.pop("COMPILATION_CACHE_ENABLE_CACHING"), "YES")
        self.assertEqual(settings.pop("COMPILATION_CACHE_CAS_PATH"), str(cache))
        self.assertEqual(settings.pop("CLANG_ENABLE_PREFIX_MAPPING"), "YES")
        self.assertEqual(settings.pop("CLANG_OTHER_PREFIX_MAPPINGS"), f'"{directory}=/^velune"')
        self.assertEqual(settings.pop("SWIFT_ENABLE_COMPILE_CACHE"), "NO")
        self.assertEqual(actual, params)

    def test_macos_tracks_and_stages_cloudflare_template_sources(self):
        template = self.root / support.CLOUDFLARE_TEMPLATE
        required = {*support.CLOUDFLARE_TEMPLATE_ROOT_FILES, "src/index.ts", "container/daemon.mjs"}
        excluded = {"node_modules/tool.mjs", ".wrangler/bundle.mjs", "src/.DS_Store",
                    "container/dist/generated.mjs", ".dev.vars"}
        for relative in required | excluded:
            path = template / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(relative)
        destination = self.root / "app/Contents/Resources/cloudflare-sandbox"
        (destination / ".wrangler").mkdir(parents=True)
        with patch.object(support, "ROOT", self.root):
            before = source_snapshot(self.root, "macos")
            support.stage_cloudflare_template(destination)
            self.assertEqual({path.relative_to(destination).as_posix()
                              for path in destination.rglob("*") if path.is_file()}, required)
            self.assertFalse((destination / ".wrangler").exists())
            for relative in required:
                self.assertIn((support.CLOUDFLARE_TEMPLATE / relative).as_posix(), before)
            for relative in excluded:
                (template / relative).write_text("cache update")
            self.assertEqual(source_snapshot(self.root, "macos"), before)
            (template / "src/index.ts").write_text("source update")
            self.assertNotEqual(source_snapshot(self.root, "macos"), before)

    def test_archive_digest_preserves_path_order_and_does_not_expand_directory_links(self):
        directory = self.root / "app"
        directory.mkdir()
        (directory / "main").write_bytes(b"code")
        (self.root / "app.txt").write_bytes(b"notes")
        (self.root / "link").symlink_to("app", target_is_directory=True)
        (self.root / "SOURCE-ARCHIVE.json").write_bytes(b"manifest")
        (self.root / "build-output").mkdir()
        (self.root / "build-output" / "staged").write_bytes(b"ignored")
        # Older archives order app.txt ahead of app/main and record only the link target.
        expected = hashlib.sha256(b"app\0Dapp.txt\0Fnotesapp/main\0Fcodelink\0Lapp").hexdigest()
        self.assertEqual(source_tree_digest(self.root), expected)

    def test_source_archive_stays_clean_after_managed_run(self):
        scripts = self.copy_build_scripts()
        source = scripts / 'build_lock.py'
        manifest = {
            'source_commit': 'a' * 40,
            'source_tag': 'v0.0.0-test',
            'source_tree_sha256': source_tree_digest(self.root),
        }
        (self.root / 'SOURCE-ARCHIVE.json').write_text(json.dumps(manifest))

        python = [sys.executable, '-E', '-X', 'pycache_prefix=']
        script = 'scripts/build-support.py'
        provenance = [*python, '-B', script, 'source-provenance']
        cli = [*python, script]
        clean = {'source_commit': manifest['source_commit'], 'source_tag': manifest['source_tag'], 'dirty': False}

        state = self.root / 'build-output/isolated-admission'
        state.mkdir(parents=True, exist_ok=True)
        isolated = {
            **os.environ,
            'VELUNE_BUILD_LOCK_PATH': str(state / 'agent-build.lock'),
            'VELUNE_ADMISSION_DIR': str(state / 'admission'),
            'VELUNE_ADMISSION_LOG_DIR': str(state / 'logs'),
            'VELUNE_ADMISSION_RECORDER': '0',
            'VELUNE_ADMISSION_PRESSURE_CHECK': '0', 'VELUNE_BUILD_DISK_RECLAIM': '0', 'VELUNE_REMOTE_BUILD_HOST': 'local',
        }

        def run(command):
            return json.loads(subprocess.check_output(command, cwd=self.root, env=isolated))

        self.assertEqual(run(provenance), clean)
        managed = [*cli, 'run', '--platform', 'macos', '--profile', 'dev', '--', *cli, 'source-provenance']
        self.assertEqual(run(managed), clean)
        self.assertTrue(list((scripts / '__pycache__').glob('*.pyc')))
        receipt = self.root / 'build-output/build-state/results/macos-dev-development-success.json'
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
        legacy_console = {**os.environ, 'PYTHONIOENCODING': 'cp1252', 'VELUNE_ADMISSION_LEASE': 'bindgen-fixture'}
        failure = subprocess.run([*command, 'verify-bindings', *options], capture_output=True, env=legacy_console)
        self.assertEqual(failure.returncode, 1)
        self.assertIn('构建失败', failure.stderr.decode('utf-8'))
        library.write_text('new build')
        success = subprocess.run([*command, 'bindgen', *options], check=True, capture_output=True, env=legacy_console)
        self.assertIn('绑定已更新', success.stdout.decode('utf-8'))
    def test_matching_bindings_use_the_recorded_generator_without_cargo(self):
        generator = self.root / 'generator'
        generator.write_text('#!' + sys.executable + '\nimport pathlib,sys\na=sys.argv\nout=pathlib.Path(a[a.index("--out-dir")+1]);out.mkdir(exist_ok=True)\n(out/"Probe.swift").write_text("same interface")\n')
        generator.chmod(0o755)
        library = self.root / 'library'
        library.write_text('native')
        directory = self.root / 'generated'
        initial = argparse.Namespace(library=str(library), language='swift', generator=str(generator),
                                     out_dir=str(directory), artifact=None)
        support.bindings(initial)
        cached = argparse.Namespace(library=str(library), language='swift', generator=str(generator),
                                    out_dir=str(directory), artifact=None)
        with patch.object(support, 'ensure_bindgen', side_effect=AssertionError('cargo must not start')):
            support.bindings(cached)
        self.assertEqual((directory / 'Probe.swift').read_text(), 'same interface')

    def test_other_binding_consumer_cannot_replace_the_recorded_generator(self):
        library = self.root / 'library'
        library.write_text('native library')
        android = argparse.Namespace(library=str(library), language='kotlin', generator=None,
                                     out_dir=str(self.root / 'android'), artifact=None)
        ios = argparse.Namespace(library=str(library), language='swift', generator=None,
                                 out_dir=str(self.root / 'ios'), artifact=None)
        generator_name = 'velune-bindgen.exe' if os.name == 'nt' else 'velune-bindgen'
        shared = self.root / 'build-output/build-tools/debug' / generator_name
        shared.parent.mkdir(parents=True)
        original_run = subprocess.run
        build_flavors = iter(('from Android', 'from iOS'))

        def run(command, **kwargs):
            if command[0] == 'cargo' or 'velune-bindgen' in command:
                flavor = next(build_flavors)
                shared.write_text(
                    '#!' + sys.executable + '\n'
                    'from pathlib import Path\n'
                    'import sys\n'
                    'out = Path(sys.argv[sys.argv.index("--out-dir") + 1])\n'
                    f'(out / "interface").write_text({flavor!r})\n'
                )
                shared.chmod(0o755)
                return subprocess.CompletedProcess(command, 0)
            return original_run(command, **kwargs)

        state = self.root / 'build-output/build-state'
        with patch.multiple(support, ROOT=self.root, STATE=state), \
                patch.object(support.subprocess, 'run', side_effect=run):
            support.bindings(android)
            support.bindings(ios)
            support.bindings(android, verify=True)
            self.assertEqual((Path(android.out_dir) / 'interface').read_text(), 'from Android')
            self.assertEqual((Path(ios.out_dir) / 'interface').read_text(), 'from iOS')
            android_generator = Path(support.load_stamp(Path(android.out_dir))['generator_path'])
            ios_generator = Path(support.load_stamp(Path(ios.out_dir))['generator_path'])
            self.assertNotEqual(android_generator, ios_generator)
            self.assertNotEqual(support.digest(android_generator), support.digest(shared))
            android_generator.write_text('damaged producer')
            with self.assertRaisesRegex(ValueError, '不是当前配套产物'):
                support.bindings(android, verify=True)
            support.bindings(ios, verify=True)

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
                    app = Path('build-output') / output / 'Velune'
                    (self.root / app).mkdir(parents=True)
                    executable = app / 'Velune.exe'
                    assembly = app / 'Velune.dll'
                    (self.root / executable).write_text('unchanged apphost')
                    (self.root / assembly).write_text('old managed application')
                    before = support.artifact_identity('windows', profile)
                    (self.root / assembly).write_text('new managed application')
                    after = support.artifact_identity('windows', profile)
                    self.assertEqual(before[executable.as_posix()], after[executable.as_posix()])
                    self.assertNotEqual(before[assembly.as_posix()], after[assembly.as_posix()])
        finally:
            support.ROOT = old_root

    def test_ios_source_identity_tracks_shared_pane_layout(self):
        shared = self.root / 'app/mac/WorkspaceModel/PaneLayout.swift'
        shared.parent.mkdir(parents=True)
        shared.write_text('original pane layout')
        with patch.object(support, 'ROOT', self.root):
            before = source_identity(self.root, 'ios')
            shared.write_text('changed pane layout')
            self.assertNotEqual(source_identity(self.root, 'ios'), before)

    def test_cargo_incremental_override_changes_input_identity(self):
        with patch.dict('os.environ', {'CARGO_INCREMENTAL': ''}):
            before = source_identity(self.root, 'macos')
            native = native_source_identity(self.root, 'python', 'dev', 'default')
        with patch.dict('os.environ', {'CARGO_INCREMENTAL': '1'}):
            self.assertNotEqual(source_identity(self.root, 'macos'), before)
            self.assertNotEqual(native_source_identity(self.root, 'python', 'dev', 'default'), native)

    def test_ios_receipt_tracks_loaded_debug_code_and_release_executable(self):
        old_root, old_state = support.ROOT, support.STATE
        support.ROOT, support.STATE = self.root, self.root/'build-output/build-state'
        try:
            subprocess.run(['git','init','-q',str(self.root)],check=True)
            bundle='isolated DerivedData/Build/Products/Debug-iphonesimulator/Velune.app'
            stub=bundle+'/Velune'; library=bundle+'/Velune.debug.dylib'
            native='build-output/cross-rust/aarch64-apple-ios-sim/debug/libvelune_bindings.a'
            first={stub:b'fixed Xcode Debug launcher',library:b'first Swift implementation',native:b'native implementation'}
            for name, data in first.items():
                path=self.root/name; path.parent.mkdir(parents=True,exist_ok=True); path.write_bytes(data)
            app = self.root / bundle
            (app / 'Info.plist').write_text('original app metadata')
            resource = app / 'assets.bundle/content'
            resource.parent.mkdir()
            resource.write_text('original resource')
            def xcode_product(sdk, exe, debug_library=None):
                record = '\0'.join((sdk, str(self.root / exe), str(self.root / debug_library) if debug_library else ''))
                return [sys.executable, '-c',
                        f'from os import environ; from pathlib import Path; Path(environ["VELUNE_IOS_XCODE_PRODUCT"]).write_text({record!r})']

            stale = self.root / 'build-output/ios/Build/Products/Debug-iphonesimulator/Velune.app/Velune'
            stale.parent.mkdir(parents=True)
            stale.write_bytes(b'wrong build from another invocation')
            args = argparse.Namespace(platform='ios', profile='dev', purpose='development', android_native_only=False,
                                      android_assemble_only=False, ios_native_only=False, ios_sdk='iphonesimulator',
                                      command=xcode_product('iphonesimulator', stub, library))
            self.assertEqual(support.run(args), 0)
            before=json.loads((support.STATE/'results/ios-dev.json').read_text())['artifacts']
            self.assertEqual(support.verify_ios_simulator_build(), app)

            for file in (app / 'Info.plist', resource):
                original = file.read_text()
                file.write_text('changed')
                with self.assertRaisesRegex(ValueError, '模拟器包内容已变化'):
                    support.verify_ios_simulator_build()
                file.write_text(original)
            self.assertEqual(support.verify_ios_simulator_build(), app)

            input_file = self.root / 'app/ios/Probe.swift'
            input_file.parent.mkdir(parents=True)
            input_file.write_text('new Swift source')
            with self.assertRaisesRegex(ValueError, '与当前输入不符'):
                support.verify_ios_simulator_build()
            input_file.unlink()
            self.assertEqual(support.verify_ios_simulator_build(), app)

            changed=b'changed Swift implementation'
            (self.root/library).write_bytes(changed)
            self.assertEqual(support.run(args), 0)
            after=json.loads((support.STATE/'results/ios-dev.json').read_text())['artifacts']
            self.assertNotEqual(before,after,'A fixed Debug launcher must not hide changed loaded Swift code')
            self.assertEqual(before,{name:hashlib.sha256(data).hexdigest() for name,data in first.items()})
            self.assertEqual(after,{**before,library:hashlib.sha256(changed).hexdigest()})

            success = support.STATE / 'results/ios-dev-success.json'
            old_success = success.read_bytes()
            (self.root/library).unlink()
            self.assertEqual(support.run(args), 1)
            self.assertEqual(success.read_bytes(), old_success)
            (self.root/library).write_bytes(changed)
            with self.assertRaisesRegex(ValueError, '与当前输入不符'):
                support.verify_ios_simulator_build()

            generation_receipt = self.root / 'build-output/ios-generated/.velune-bindings.json'
            generation_receipt.parent.mkdir()
            generation_receipt.write_text('{}')
            args.ios_native_only = True
            args.command = [sys.executable, '-c', 'pass']
            self.assertEqual(support.run(args), 0)
            native_receipt = json.loads((support.STATE/'results/ios-native-iphonesimulator-dev.json').read_text())
            self.assertEqual(set(native_receipt['artifacts']), {native, 'build-output/ios-generated/.velune-bindings.json'})
            self.assertNotIn('simulator_app', native_receipt)
            self.assertEqual(success.read_bytes(), old_success)

            release={
                'build-output/ios/Build/Products/Release-iphoneos/Velune.app/Velune':b'release executable',
                'build-output/cross-rust/aarch64-apple-ios/release/libvelune_bindings.a':b'release native implementation',
            }
            for name,data in release.items():
                path=self.root/name; path.parent.mkdir(parents=True,exist_ok=True); path.write_bytes(data)
            args.profile = 'release'
            args.ios_native_only = False
            args.ios_sdk = 'iphoneos'
            args.command = xcode_product('iphoneos', next(iter(release)))
            self.assertEqual(support.run(args),0)
            receipt=json.loads((support.STATE/'results/ios-iphoneos-release.json').read_text())
            self.assertEqual(receipt['artifacts'],{name:hashlib.sha256(data).hexdigest() for name,data in release.items()})
            self.assertNotIn('simulator_app', receipt)
            self.assertTrue(receipt['current'])
        finally:
            support.ROOT, support.STATE = old_root, old_state
    def test_changed_input_cannot_publish_current_success(self):
        old_root, old_state = support.ROOT, support.STATE
        support.ROOT, support.STATE = self.root, self.root/'build-output/build-state'
        try:
            subprocess.run(['git','init','-q',str(self.root)],check=True)
            source=self.root/'app/mac/Probe.swift'; source.parent.mkdir(parents=True); source.write_text('before')
            args=argparse.Namespace(platform='macos',profile='dev',purpose='development',
                                    android_native_only=False, android_assemble_only=False, reuse_macos_build=False,rebuild=False,command=[sys.executable,'-c','pass'])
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

        state = self.root / 'build-output/build-state'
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
                                  android_native_only=False, android_assemble_only=False, reuse_macos_build=False, rebuild=False, command=[sys.executable, '-c', 'pass'])

        with patch.multiple(support, ROOT=self.root, STATE=state):
            self.assertEqual(support.run(args), 0)
            with patch.object(macos_build, 'verify_macos_signature') as codesign, \
                    patch.object(macos_build, 'source_provenance', return_value=provenance) as source_provenance:
                result = support.verify_macos_build('dev')
                self.assertEqual(result['bindingsSHA256'], support.digest(bindings))
                codesign.assert_called_once_with(bundle, None)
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

    def test_macos_dev_reuse_preserves_build_receipt_and_rebuilds_when_invalidated(self):
        self.assert_macos_build_reuse('dev', 'development')

    def test_macos_daily_reuse_preserves_build_receipt(self):
        self.assert_macos_build_reuse('release', 'daily')

    def assert_macos_build_reuse(self, profile, purpose):
        from macos_identity import app_bundle_path, stamp

        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        subprocess.run(['git', '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid',
                        '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null', 'commit',
                        '--allow-empty', '-qm', 'test baseline'], cwd=self.root, check=True)
        (self.root / '.gitignore').write_text('build-output/\n')
        state = self.root / 'build-output/build-state'
        source = self.root / 'packages/bindings/src/lib.rs'
        source.parent.mkdir(parents=True)
        source.write_text('before')
        bundle = app_bundle_path(self.root, profile, purpose)
        plist = stamp({}, self.root, purpose)
        packaged_library = bundle / 'Contents/Frameworks/libvelune_bindings.dylib'
        count = self.root / 'build-output/count'
        native_directory = 'debug' if profile == 'dev' else 'release'
        native_library = self.root / 'target' / native_directory / 'libvelune_bindings.dylib'
        files = {
            bundle / 'Contents/Info.plist': plistlib.dumps(plist),
            bundle / 'Contents/MacOS' / plist['CFBundleExecutable']: b'executable',
            packaged_library: b'packaged native library',
            bundle.parent / 'binary-sha256.txt': b'recorded hashes',
            native_library: b'raw native library',
        }

        with patch.multiple(support, ROOT=self.root, STATE=state), \
                patch.object(support, 'signing_identity', return_value='A' * 40), \
                patch.object(macos_build, 'prepare_runtime_support', return_value=0) as prepare, \
                patch.object(macos_build, 'macos_build_inputs', return_value=('installed inputs', None)) as inputs, \
                patch.object(macos_build, 'macos_build_toolchain_matches', return_value=True), \
                patch.object(macos_build, 'verify_macos_signature') as verify_signature:
            manifest = dict(support.source_provenance(support.ROOT), execution_context=plist['VeluneExecutionContext'],
                            profile=profile, purpose=purpose)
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
            args = argparse.Namespace(platform='macos', profile=profile, purpose=purpose,
                                      android_native_only=False, android_assemble_only=False, reuse_macos_build=True, rebuild=False, command=[sys.executable, '-c', producer])
            result = state / 'results' / f'macos-{profile}-{purpose}.json'
            success = result.with_name(result.stem + '-success.json')

            if profile == 'dev':
                self.assertIsNone(support.run(args, reuse_only=True))
                prepare.assert_not_called()
                self.assertFalse(count.exists())
                self.assertFalse(result.exists())
            self.assertEqual(support.run(args), 0)
            first_success = success.read_bytes()
            native_library.unlink()
            if profile == 'dev':
                first_idle, second_idle, newcomer = (self.root / name for name in ('idle-1', 'idle-2', 'new'))
                for workspace in (first_idle, second_idle, newcomer):
                    workspace.mkdir()
                expected_eviction = macos_identity.identity(first_idle, 'development')['bundleIdentifier']
                macos_identity.identity(second_idle, 'development')
                self.assertEqual(support.run(args, reuse_only=True), 0)
                prepare.assert_called_once()
                self.assertTrue(json.loads(result.read_text())['reused'])
                self.assertEqual(macos_identity.identity(newcomer, 'development')['bundleIdentifier'], expected_eviction)
            self.assertEqual(support.run(args), 0)
            self.assertEqual(count.read_text().splitlines(), ['build'])
            self.assertTrue(json.loads(result.read_text())['reused'])
            self.assertEqual(success.read_bytes(), first_success)
            if purpose == 'daily':
                return

            for index, invalidate in enumerate((
                lambda: source.write_text('an edit'),
                lambda: setattr(inputs, 'return_value', ('updated runtime', None)),
                lambda: packaged_library.write_bytes(b'wrong library'),
                lambda: setattr(verify_signature, 'side_effect', ValueError('invalid seal')),
                lambda: setattr(args, 'rebuild', True),
            ), start=2):
                invalidate()
                if profile == 'dev':
                    previous = result.read_bytes()
                    prepared = prepare.call_count
                    self.assertIsNone(support.run(args, reuse_only=True))
                    self.assertEqual(prepare.call_count, prepared)
                    self.assertEqual(result.read_bytes(), previous)
                self.assertEqual(support.run(args), 0)
                self.assertEqual(len(count.read_text().splitlines()), index)
                self.assertFalse(json.loads(result.read_text()).get('reused', False))
                verify_signature.side_effect = None

            args.rebuild = False
            certificate = 'A' * 40
            inputs.return_value = ('certificate A inputs', certificate)
            self.assertEqual(support.run(args), 0)
            self.assertFalse(json.loads(result.read_text()).get('reused', False))
            signed_success = success.read_bytes()
            verify_signature.reset_mock()
            self.assertEqual(support.run(args), 0)
            self.assertTrue(json.loads(result.read_text())['reused'])
            self.assertEqual(success.read_bytes(), signed_success)
            verify_signature.assert_called_once_with(bundle, certificate)

            inputs.return_value = ('certificate B inputs', 'B' * 40)
            self.assertEqual(support.run(args), 0)
            self.assertFalse(json.loads(result.read_text()).get('reused', False))

            previous_success = success.read_bytes()
            previous_count = count.read_bytes()
            prepare.return_value = 42
            self.assertEqual(support.run(args), 42)
            self.assertEqual(json.loads(result.read_text())['exit_code'], 42)
            self.assertEqual(success.read_bytes(), previous_success)
            self.assertEqual(count.read_bytes(), previous_count)

    def test_macos_runtime_rejects_new_lock_with_old_installed_modules(self):
        sources = self.root / 'packages/agent-runtime/runtime-support'
        runtime = self.root / 'build-output/runtime-support'
        package = 'node_modules/huihua'
        for path in (sources, runtime / package):
            path.mkdir(parents=True)
        (runtime / 'THIRD_PARTY_NOTICES.md').touch()
        (runtime / package / 'package.json').write_text('{"version":"1.0.0"}')
        installed = {'packages': {package: {'version': '1.0.0', 'integrity': 'original'}}}
        (runtime / 'node_modules/.package-lock.json').write_text(json.dumps(installed))
        for directory in (sources, runtime):
            (directory / 'package.json').write_text('{}')
            (directory / 'package-lock.json').write_text(json.dumps(installed))
        self.assertTrue(macos_build.npm_runtime_matches(self.root))

        new_lock = {'packages': {package: {'version': '1.0.0', 'integrity': 'updated'}}}
        for directory in (sources, runtime):
            (directory / 'package-lock.json').write_text(json.dumps(new_lock))
        self.assertFalse(macos_build.npm_runtime_matches(self.root))

    def test_macos_reuse_tracks_local_build_tools(self):
        root = self.root.resolve()
        runtime = root / 'build-output/runtime-support'
        (runtime / 'node_modules/huihua').mkdir(parents=True)
        (runtime / 'xurl/bin').mkdir(parents=True)
        (runtime / 'xurl/bin/xurl').touch(mode=0o700)
        (runtime / 'xurl/REVISION').touch()
        (runtime / 'xurl/LICENSE').touch()
        (runtime / 'xurl/.macos-build.json').touch()
        (runtime / 'package.json').touch()
        (runtime / 'package-lock.json').touch()
        (runtime / 'THIRD_PARTY_NOTICES.md').touch()
        shim = root / 'cargo'
        driver = root / 'standalone-mbx'
        shim.touch(mode=0o700)
        driver.touch(mode=0o700)
        shim.with_name('mbx-target').write_text(str(driver) + '\n')
        global_config = root / 'Library/Application Support/mbx/config.toml'
        global_config.parent.mkdir(parents=True)
        args = argparse.Namespace(platform='macos', profile='dev', purpose='development', reuse_macos_build=True)

        selected_signer = {'VELUNE_MACOS_SIGNING_SELECTOR': 'A' * 40}
        # A fixture inside a checkout must ignore the enclosing checkout's Cargo config.
        external_configs = {parent / '.cargo' / name for parent in root.parents for name in ('config', 'config.toml')}
        exists = Path.exists
        with patch.object(Path, 'exists', lambda path: path not in external_configs and exists(path)), \
                patch.object(macos_build.sys, 'platform', 'darwin'), \
                patch.object(macos_build.Path, 'home', return_value=root), \
                patch.object(macos_build, 'is_git_checkout', return_value=True), \
                patch.object(macos_build, 'source_provenance', return_value={'source_commit': 'same'}), \
                patch.object(macos_build.shutil, 'which', side_effect=lambda name, path: None if name == 'mbx' else str(shim)), \
                patch.object(macos_build.subprocess, 'check_output', return_value='SDK build'):
            baseline = macos_build.macos_build_inputs(root, args, selected_signer)
            self.assertIsNotNone(baseline)
            rotated = dict(selected_signer, VELUNE_MACOS_SIGNING_SELECTOR='B' * 40)
            self.assertNotEqual(baseline, macos_build.macos_build_inputs(root, args, rotated))
            # Admission adds this directory; counting it made every pre-admission app reuse miss.
            gate = str(Path(macos_build.__file__).resolve().parent / 'admission-bin')
            before = macos_build.macos_build_inputs(root, args, dict(selected_signer, PATH=os.environ['PATH']))
            self.assertIsNotNone(before)
            self.assertEqual(before, macos_build.macos_build_inputs(
                root, args, dict(selected_signer, PATH=gate + os.pathsep + os.environ['PATH'])))
            goroot = root / 'go-default'
            (goroot / 'bin').mkdir(parents=True)
            (goroot / 'bin/go').touch(mode=0o700)
            with patch.object(macos_build.subprocess, 'check_output', return_value=str(goroot)):
                configured = dict(selected_signer, GOROOT=str(goroot))
                go_inputs = macos_build.macos_build_inputs(root, args, configured)
                self.assertIsNotNone(go_inputs)
                (goroot / 'bin/go').write_text('new toolchain')
                self.assertNotEqual(go_inputs, macos_build.macos_build_inputs(root, args, configured))
            self.assertNotEqual(baseline, macos_build.macos_build_inputs(root, args, dict(selected_signer, MBX_LINKER='system')))
            daily = argparse.Namespace(platform='macos', profile='release', purpose='daily', reuse_macos_build=True)
            self.assertIsNotNone(macos_build.macos_build_inputs(root, daily, selected_signer))
            for environment in ({'CI': 'true'}, {'CARGO_PROFILE_RELEASE_OPT_LEVEL': '1'}, {'CARGO_INCREMENTAL': '1'},
                                {'XCODE_XCCONFIG_FILE': 'custom.xcconfig'},
                                {'SDKROOT': '/custom/macos-sdk'}, {'GOROOT': '/custom/go'}):
                with self.subTest(override=next(iter(environment))):
                    self.assertIsNone(macos_build.macos_build_inputs(root, daily, selected_signer | environment))
            global_config.write_text('share_workspace_root = true\n')
            with_global_config = macos_build.macos_build_inputs(root, args, selected_signer)
            self.assertNotEqual(baseline, with_global_config)
            (root / '.mbx.toml').write_text('incremental = true\n')
            with_workspace_config = macos_build.macos_build_inputs(root, args, selected_signer)
            self.assertNotEqual(with_global_config, with_workspace_config)
            driver.write_text('updated mbx executable')
            self.assertNotEqual(with_workspace_config, macos_build.macos_build_inputs(root, args, selected_signer))

            selection = root / '.config/velune/macos-swiftpm'
            selection.parent.mkdir(parents=True)
            self.assertIsNone(macos_build.local_macos_swiftpm({}))
            swiftpm_bin = root / 'test-toolchain/usr/bin'
            swiftpm_bin.mkdir(parents=True)
            swift_driver = swiftpm_bin / 'swift'
            swift_package = swiftpm_bin / 'swift-package'
            swift_driver.touch(mode=0o700)
            swift_package.touch(mode=0o700)
            (swiftpm_bin / 'swift-build').symlink_to(swift_package)
            selection.symlink_to(swiftpm_bin.parent.parent, target_is_directory=True)
            self.assertEqual(macos_build.local_macos_swiftpm({}), swiftpm_bin)
            self.assertIsNone(macos_build.local_macos_swiftpm({'SWIFT_EXEC_MANIFEST': str(swift_driver)}))
            self.assertIsNone(macos_build.local_macos_swiftpm({'CI': '1'}))
            no_override = macos_build.macos_build_inputs(root, args, selected_signer)
            environment = dict(selected_signer, VELUNE_MACOS_SWIFTPM_BIN=str(swiftpm_bin))
            with patch.object(macos_build.subprocess, 'check_output',
                              side_effect=lambda argv, **_: str(shim) if '--find' in argv else 'SDK build'):
                selected = macos_build.macos_build_inputs(root, args, environment)
                self.assertIsNotNone(selected)
                self.assertNotEqual(no_override, selected)
                swift_package.write_text('updated SwiftPM at the same path')
                self.assertNotEqual(selected, macos_build.macos_build_inputs(root, args, environment))

    def test_macos_signed_reuse_requires_the_configured_certificate(self):
        bundle = self.root / 'Velune Dev.app'
        certificate = 'A' * 40
        with patch.object(macos_build.subprocess, 'run',
                          return_value=subprocess.CompletedProcess([], 3, '', 'signer mismatch')) as command:
            with self.assertRaisesRegex(ValueError, 'signer mismatch'):
                macos_build.verify_macos_signature(bundle, certificate)
            command.assert_called_once_with(
                ['/usr/bin/codesign', '--verify', '--deep', '--strict',
                 f'-R=certificate leaf = H"{certificate}"', str(bundle)],
                capture_output=True, text=True,
            )

    def test_bindgen_builds_from_the_physical_registry_home(self):
        # uniffi_bindgen fails to find askama.toml when rustc reads ~/.cargo/registry through a symlink.
        home, cache = self.root / 'home/.cargo', self.root / 'cache/cargo'
        home.mkdir(parents=True)
        for name in ('registry', 'git'):
            (cache / name).mkdir(parents=True)
            (home / name).symlink_to(cache / name)
        plain = self.root / 'plain/.cargo'
        (plain / 'registry').mkdir(parents=True)
        state = self.root / 'build-output/build-state'
        generator_name = 'velune-bindgen.exe' if os.name == 'nt' else 'velune-bindgen'
        produced = self.root / 'build-output/build-tools/debug' / generator_name

        def cargo_produced(command, **kwargs):
            produced.parent.mkdir(parents=True, exist_ok=True)
            produced.write_text('generator')
            return subprocess.CompletedProcess(command, 0)

        for configured, expected in ((home, cache.resolve()), (plain, plain)):
            with patch.multiple(support, ROOT=self.root, STATE=state), \
                    patch.dict(os.environ, {'CARGO_HOME': str(configured)}), \
                    patch.object(support.bindgen_cache.subprocess, 'run') as cargo:
                cargo.side_effect = cargo_produced
                support.ensure_bindgen()
            self.assertEqual(cargo.call_args.kwargs['env']['CARGO_HOME'], str(expected))


if __name__=='__main__': unittest.main()
