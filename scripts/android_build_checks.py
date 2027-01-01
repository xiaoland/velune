import argparse
import json
import os
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

import remote_android
import remote_build
from android_lint_metadata import copy_newer_metadata
from build_inputs import native_source_identity, source_snapshot
from build_source import source_tree_digest
from build_support_fixture import BuildSupportFixture, support


class AndroidBuildChecks(BuildSupportFixture):
    def test_remote_gradle_success_does_not_start_the_local_jvm(self):
        tasks = [":app:assembleDebug", ":app:testDebugUnitTest", ":app:lintDebug"]
        with patch.object(sys, "argv", ["remote_android.py", "gradle", *tasks]), \
                patch.dict(os.environ, {remote_build.SETTING: "busy.example,idle.example"}), \
                patch.object(remote_build, "check_connection", side_effect=[True, False]), \
                patch.object(remote_android, "gradle") as gradle, \
                patch.object(os, "execve", side_effect=AssertionError("unexpected local Gradle")):
            remote_android.main()
        gradle.assert_called_once_with(remote_android.ROOT, "idle.example", tasks)

    def test_remote_source_excludes_signing_inputs_even_when_tracked(self):
        root = self.root / "checkout"
        stage = self.root / "source"
        root.mkdir()
        stage.mkdir()
        def git(*args):
            subprocess.run(["git", *args], cwd=root, check=True, stdout=subprocess.DEVNULL)

        git("init", "-q")
        names = {"app.json", "runtime-settings.json", "android-release.json", "test.p12", "test.der",
                 ".svc.env.local", "AGENTS.local.md", ".env.fixture"}
        for name in names:
            (root / name).write_text(name)
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture")
        (root / "app.json").write_text("working copy")
        remote_build.stage_source(root, stage, {"ANDROID_RELEASE_KEYSTORE_PATH": str(root / "runtime-settings.json")})
        self.assertEqual({path.name for path in stage.iterdir()}, {"SOURCE-ARCHIVE.json", "app.json"})
        self.assertEqual((stage / "app.json").read_text(), "working copy")
        self.assertTrue(json.loads((stage / "SOURCE-ARCHIVE.json").read_text())["dirty"])

    def test_android_archive_ignores_bindings_build_outputs(self):
        module = self.root / "app/android/bindings"
        module.mkdir(parents=True)
        recipe = module / "build.gradle.kts"
        recipe.write_text("original bindings module")
        original_snapshot = source_snapshot(self.root, "android")
        original_digest = source_tree_digest(self.root)
        self.assertIn(recipe.relative_to(self.root).as_posix(), original_snapshot)

        generated = module / "build/intermediates/lint-cache/lintAnalyzeDebug/maven.google/master-index.xml"
        generated.parent.mkdir(parents=True)
        generated.write_text("downloaded lint input")
        self.assertEqual(source_snapshot(self.root, "android"), original_snapshot)
        self.assertEqual(source_tree_digest(self.root), original_digest)

        recipe.write_text("updated bindings module")
        self.assertNotEqual(source_snapshot(self.root, "android"), original_snapshot)
        self.assertNotEqual(source_tree_digest(self.root), original_digest)

    def test_android_lint_metadata_preserves_refresh_age_and_scope(self):
        source = self.root / "producer"
        target = self.root / "consumer"
        marker = Path("lint-cache-version.txt")
        public = Path("maven.google/androidx/compose/group-index.xml")
        private = Path("maven-versions/private.example/app/maven-metadata.xml")
        results = Path("lint-definite.xml")
        for relative in (marker, public, private, results):
            entry = source / relative
            entry.parent.mkdir(parents=True, exist_ok=True)
            entry.write_text(relative.name)
        timestamp = 1_700_000_000_000_000_000
        os.utime(source / public, ns=(timestamp, timestamp))

        copy_newer_metadata(source, target)
        self.assertEqual((target / public).read_bytes(), (source / public).read_bytes())
        self.assertEqual((target / public).stat().st_mtime_ns, timestamp)
        self.assertEqual((target / marker).read_text(), marker.name)
        self.assertFalse((target / private).exists())
        self.assertFalse((target / results).exists())

        local = target / public
        local.write_text("newer")
        os.utime(local, ns=(timestamp + 2_000_000_000, timestamp + 2_000_000_000))
        copy_newer_metadata(source, target)
        self.assertEqual(local.read_text(), "newer")

        incompatible = self.root / "other-version"
        incompatible.mkdir()
        (incompatible / marker).write_text("other version")
        copy_newer_metadata(source, incompatible)
        self.assertFalse((incompatible / public).exists())

    def test_android_fast_entry_reuses_kotlin_edits_and_rejects_native_edits(self):
        (self.root / "version.txt").write_text("0.1.0-alpha.1\n")
        scripts = self.copy_build_scripts("build-android.sh", "build-android-native.sh")
        (scripts / "version.py").touch()
        files = {
            "packages/bindings/src/lib.rs": "native source",
            "packages/bindings/uniffi.toml": "binding config",
            "app/android/app/src/Main.kt": "android source",
            "app/android/licenses/Apache-2.0.txt": "license template",
            "build-output/cross-rust/aarch64-linux-android/debug/libvelune_bindings.so": "unstripped",
            "build-output/android-native/arm64-v8a/libvelune_bindings.so": "packaged",
            "build-output/android-native/rustls-platform-verifier-0.2.0.aar": "verifier",
            "build-output/android-licenses/rust-licenses.txt": "rust licenses",
            "build-output/android-licenses/LICENSE": "project license",
        }
        for name, data in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(data)
        generator = self.root / "generator"
        generator.write_text(
            "#!/bin/bash\n"
            "while [[ \"$1\" != --out-dir ]]; do shift; done\n"
            "mkdir -p \"$2/app/velune/bindings\"\n"
            "echo generated > \"$2/app/velune/bindings/velune_bindings.kt\"\n"
        )
        generator.chmod(0o755)
        gradle = self.root / "app/android/gradlew"
        gradle.write_text(
            "#!/bin/bash\n"
            "echo reached > build-output/gradle-reached\n"
            "out=app/android/app/build/outputs/apk/debug\n"
            "mkdir -p \"$out\"\n"
            "echo apk > \"$out/app-debug.apk\"\n"
            "echo '{\"variantName\":\"debug\",\"elements\":[{\"outputFile\":\"app-debug.apk\"}]}' > \"$out/output-metadata.json\"\n"
        )
        gradle.chmod(0o755)
        env = {**os.environ, "JAVA_HOME": str(self.root), "ANDROID_HOME": str(self.root),
               "VELUNE_BUILD_MANAGED": "", "VELUNE_REMOTE_BUILD_HOST": "local",
               "VELUNE_BUILD_LOCK_PATH": str(self.root / "agent-build.lock"),
               "VELUNE_ADMISSION_DIR": str(self.root / "admission"),
               "VELUNE_ADMISSION_LOG_DIR": str(self.root / "logs"), "VELUNE_ADMISSION_RECORDER": "0"}
        cli = [sys.executable, "-B", "scripts/build-support.py"]
        native_source = subprocess.check_output([*cli, "native-source", "android"], cwd=self.root, env=env, text=True)
        options = ["--library", next(name for name in files if "cross-rust" in name),
                   "--language", "kotlin", "--generator", str(generator), "--out-dir", "build-output/android-bindings"]
        for name in files:
            if name.startswith(("build-output/android-native/", "build-output/android-licenses/")):
                options += ["--artifact", name]
        subprocess.run([*cli, "bindgen", *options, "--native-source", native_source],
                       cwd=self.root, env={**env, "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER": "from NDK"},
                       check=True)

        def assemble(*extra):
            return subprocess.run(["bash", "scripts/build-android.sh", "--skip-native", "--assemble-only", *extra],
                                  cwd=self.root, env=env, capture_output=True, text=True)

        (self.root / "app/android/app/src/Main.kt").write_text("edited kotlin")
        result = assemble()
        self.assertEqual(result.returncode, 0, result.stderr)
        reached = self.root / "build-output/gradle-reached"
        self.assertTrue(reached.is_file())
        reached.unlink()
        self.assertNotEqual(assemble("--emulator").returncode, 0, "do not package ARM bindings on x86_64")
        self.assertFalse(reached.exists())
        for name in ("packages/bindings/src/lib.rs", "packages/bindings/uniffi.toml", "app/android/licenses/Apache-2.0.txt"):
            with self.subTest(change=name):
                path = self.root / name
                previous_stat = path.stat()
                path.write_text("edited native input")
                result = assemble()
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn("当前原生输入", result.stderr)
                self.assertFalse(reached.exists())
                path.write_text(files[name])
                os.utime(path, ns=(previous_stat.st_atime_ns, previous_stat.st_mtime_ns))
        self.assertEqual(assemble().returncode, 0)
        reached.unlink()
        stamp = self.root / "build-output/android-bindings/.velune-bindings.json"
        legacy = json.loads(stamp.read_text())
        del legacy["native_source"]
        stamp.write_text(json.dumps(legacy))
        self.assertNotEqual(assemble().returncode, 0)
        self.assertFalse(reached.exists())

    def test_emulator_mode_does_not_change_the_release_abi(self):
        for script in ("build-android.sh", "build-android-native.sh"):
            result = subprocess.run(["bash", str(Path(__file__).with_name(script)), "--emulator", "--profile", "release"],
                                    text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("--emulator", result.stderr)

    def test_android_build_receipts_follow_the_outputs_of_each_entry_point(self):
        state = self.root / 'build-output/build-state'
        results = state / 'results'
        library = self.root / 'build-output/android-native/arm64-v8a/libvelune_bindings.so'
        bindings = self.root / 'build-output/android-bindings/.velune-bindings.json'
        native_result = results / 'android-native-dev.json'
        native_success = results / 'android-native-dev-success.json'
        apk_result = results / 'android-dev.json'
        apk_success = results / 'android-dev-success.json'
        args = argparse.Namespace(platform='android', profile='dev', purpose='development',
                                  android_native_only=True, android_assemble_only=False, command=[sys.executable, '-c', 'pass'])
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        (self.root / 'LICENSE').write_text('original license')
        for path in (library, bindings):
            path.parent.mkdir(parents=True)
            path.write_text('synthetic artifact')

        with patch.multiple(support, ROOT=self.root, STATE=state):
            self.assertEqual(support.run(args), 0)
            native = json.loads(native_result.read_text())
            source = native_source_identity(self.root, "android", "dev", "default")
            self.assertEqual(native["input_after"], source["identity"])
            self.assertEqual(set(native['artifacts']), {
                library.relative_to(self.root).as_posix(),
                bindings.relative_to(self.root).as_posix(),
            })
            self.assertFalse(apk_result.exists())
            emulator_library = self.root / "build-output/android-native/x86_64/libvelune_bindings.so"
            emulator_library.parent.mkdir()
            emulator_library.write_text("emulator artifact")
            args.command.append("--emulator")
            self.assertEqual(support.run(args), 0)
            emulator = json.loads((results / "android-native-emulator-dev-success.json").read_text())
            self.assertIn(emulator_library.relative_to(self.root).as_posix(), emulator["artifacts"])
            self.assertNotIn(library.relative_to(self.root).as_posix(), emulator["artifacts"])
            self.assertEqual(json.loads(native_success.read_text()), native)
            args.command.pop()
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

            args.android_assemble_only = True
            args.command = [sys.executable, '-c', 'pass']
            self.assertEqual(support.run(args), 0)
            assembled = json.loads((results / 'android-apk-dev-success.json').read_text())
            self.assertEqual(assembled['artifacts'], json.loads(success)['artifacts'])
            self.assertEqual(apk_result.read_bytes(), latest_apk_result)
            self.assertEqual(apk_success.read_bytes(), success)

            args.android_assemble_only = False
            args.android_native_only = True
            args.command = [sys.executable, '-c', 'pass']
            self.assertEqual(support.run(args), 0)
            self.assertEqual(apk_result.read_bytes(), latest_apk_result)
            self.assertEqual(apk_success.read_bytes(), success)
            self.assertEqual(json.loads(native_result.read_text())['artifacts'], native['artifacts'])

            kotlin = self.root / "app/android/app/src/Probe.kt"
            kotlin.parent.mkdir(parents=True)
            kotlin.write_text("before")
            args.command = [sys.executable, '-c', 'from pathlib import Path; Path("app/android/app/src/Probe.kt").write_text("during build")']
            self.assertEqual(support.run(args), 0)
            kotlin.write_text("before")
            args.android_native_only = False
            self.assertEqual(support.run(args), 3)
            self.assertEqual(json.loads(apk_result.read_text())["changed_inputs"], ["app/android/app/src/Probe.kt"])
            args.android_native_only = True
            args.command = [sys.executable, '-c', 'from pathlib import Path; Path("LICENSE").write_text("updated")']
            self.assertEqual(support.run(args), 3)
            self.assertEqual(json.loads(native_result.read_text())['changed_inputs'], ['LICENSE'])
