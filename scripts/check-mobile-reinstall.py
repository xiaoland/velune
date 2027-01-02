#!/usr/bin/env python3
"""Exercise the reinstall CLI against synthetic device and signing tools."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
FAKE_TOOL = r'''
import hashlib, json, os, plistlib, subprocess, sys
from datetime import datetime
from pathlib import Path

state_path = Path(os.environ["FIXTURE_STATE"])
state = json.loads(state_path.read_text())
tool, *argv = sys.argv
tool = Path(tool).name
package = "app.velune.android"
launcher = f"{package}.FixtureActivity"
ipad = "app.velune.ios"
apk = Path("app/android/app/build/outputs/apk/release/app-release.apk")
version = "0.1.0-alpha.4"
build = str(state["installed"])
bundle = "/private/var/containers/Bundle/Application/FIXTURE/Velune.app"


def save(**values):
    state.update(values)
    state_path.write_text(json.dumps(state))


if tool == "fixture-build":
    candidate = os.environ["VELUNE_BUILD_NUMBER"]
    assert subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip() == state["develop"]
    assert not Path("branch-only").exists()
    if argv[0] == "android":
        assert "fixture-password" not in " ".join(argv)
        assert os.environ["ANDROID_RELEASE_STORE_PASSWORD"] == "fixture-password"
        print("fixture-password")
        save(built=candidate)
        if state.get("build_failure"):
            sys.exit(1)
        apk.parent.mkdir(parents=True)
        apk.write_text(candidate)
    else:
        app = Path(os.environ["VELUNE_IOS_DERIVED_DATA"]) / "Build/Products/Release-iphoneos/Velune.app"
        app.mkdir(parents=True)
        info = {"CFBundleIdentifier": ipad, "CFBundleVersion": candidate,
                "CFBundleShortVersionString": "0.1.0", "VeluneDisplayVersion": version}
        (app / "Info.plist").write_bytes(plistlib.dumps(info))
        save(built=candidate)

elif tool == "adb" and argv[0] in ("connect", "disconnect"):
    assert argv[1:] == ["fixture-rt3:5555"]
    if argv[0] == "disconnect":
        save(dropped=True)
    elif state.get("dropped") and not state.get("unreachable"):
        save(stale=False)
    # adb exits 0 even when the connection attempt fails.
    print("failed to connect" if state.get("unreachable") else "connected to fixture-rt3:5555")

elif tool == "adb":
    assert argv[:2] == ["-s", "fixture-rt3:5555"]
    command = argv[2:]
    if command == ["get-state"]:
        print("device")
    elif state.get("stale") or state.get("unreachable"):
        sys.exit("error: closed")
    elif command == ["shell", "getprop", "ro.product.device"]:
        print(state.get("model", "peridot"))
    elif command == ["shell", "dumpsys", "package", package]:
        print(f"    versionCode={build}\n    versionName={version}")
    elif command[:2] == ["install", "-r"]:
        candidate = Path(command[2]).read_text()
        save(installed=int(candidate), replaced=True)
        print("Success")
    elif command == ["shell", "pm", "path", package]:
        print("package:/data/app/fake/base.apk")
    elif command == ["shell", "sha256sum", "/data/app/fake/base.apk"]:
        print(hashlib.sha256(build.encode()).hexdigest() + "  /data/app/fake/base.apk")
    elif command == ["shell", "am", "start", "-W", "-n", f"{package}/{launcher}"]:
        if state.get("launch_blocked"):
            sys.exit("Device locked")
        print("Status: ok")
        save(launched=True)
    elif command == ["shell", "pidof", package]:
        print("42")
    else:
        raise AssertionError(command)

elif tool == "aapt2":
    assert argv[:2] == ["dump", "badging"]
    print(f"package: name='{package}' versionCode='{Path(argv[2]).read_text()}' versionName='{version}'")
    if not state.get("missing_launcher"):
        print(f"launchable-activity: name='{launcher}'  label='' icon=''")
    if state.get("concurrent_update"):
        save(installed=17)

elif tool == "apksigner":
    assert argv[:2] == ["verify", "--print-certs"]
    cert = b"different cert" if state.get("wrong_cert") else b"fixture cert"
    prefix = "Signer #1" if state.get("legacy_apksigner") else "V2 Signer:"
    print(f"{prefix} certificate SHA-256 digest: {hashlib.sha256(cert).hexdigest()}")

elif tool == "xcrun":
    assert argv[0:2] == ["devicectl", "device"]
    assert argv[argv.index("--device") + 1] == "fixture-ipad"
    command = argv[2:4]
    if command == ["info", "details"]:
        result = {"hardwareProperties": {"deviceType": "iPad", "reality": "physical", "udid": "fixture-udid"}}
    elif command == ["info", "lockState"]:
        result = {"passcodeRequired": False, "unlockedSinceBoot": True}
    elif command == ["info", "apps"]:
        # Xcode 26.2 over RoamRun lists no apps for iPadOS 27; apps_listed models a toolchain that does.
        listed = [{"bundleIdentifier": ipad, "version": "0.1.0", "bundleVersion": build}]
        result = {"apps": listed if state.get("apps_listed") else []}
    elif command == ["install", "app"]:
        if state.get("transfer_seconds", 0) >= int(argv[argv.index("--timeout") + 1]):
            sys.exit("Timed out while transferring the app over RoamRun")
        candidate = plistlib.loads((Path(argv[-1]) / "Info.plist").read_bytes())["CFBundleVersion"]
        save(installed=int(candidate), replaced=True)
        result = {"installedApplications": [{"bundleID": ipad, "installationURL": f"file://{bundle}/"}]}
    elif command == ["process", "launch"]:
        assert ipad == argv[-1]
        save(launched=True)
        result = {"process": {"processIdentifier": 42}}
    elif command == ["info", "processes"]:
        running = bundle.replace("FIXTURE", "PREVIOUS") if state.get("stale_process") else bundle
        result = {"runningProcesses": [{"processIdentifier": 42, "executable": f"file://{running}/Velune"}]}
    else:
        raise AssertionError(command)
    Path(argv[argv.index("--json-output") + 1]).write_text(json.dumps({"result": result}))

elif tool == "security":
    expires = datetime(2000 if state.get("expired") else 2099, 1, 1)
    sys.stdout.buffer.write(plistlib.dumps({"ExpirationDate": expires, "ProvisionedDevices": ["fixture-udid"],
        "Entitlements": {"application-identifier": f"fixture-team.{ipad}"}}))

elif tool != "codesign":
    raise AssertionError(tool)
'''


class ReinstallTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.repo = root / "repo"
        self.repo.mkdir()
        scripts = self.repo / "scripts"
        scripts.mkdir()
        self.git("init", "-q", "-b", "develop")
        shutil.copy(SCRIPTS / "version.py", scripts)
        (self.repo / "version.txt").write_text("0.1.0-alpha.4\n")
        for platform in ("ios", "android"):
            (scripts / f"build-{platform}.sh").write_text(f'exec fixture-build {platform} "$@"\n')
        self.git("add", ".")
        self.git("-c", "user.name=Fixture", "-c", "user.email=example@example.test", "commit", "-qm", "develop")
        self.revision = self.git("rev-parse", "HEAD")
        self.git("switch", "-qc", "fixture-branch")
        (self.repo / "branch-only").touch()
        for name in ("reinstall-mobile.py", "build_lock.py", "remote_android.py", "remote_build.py", "remote_cargo.py", "build_source.py"):
            shutil.copy(SCRIPTS / name, scripts)

        tools = root / "bin"
        tools.mkdir()
        executable = tools / "fixture-build"
        executable.write_text(f"#!{sys.executable}\n" + FAKE_TOOL)
        executable.chmod(0o700)
        sdk = root / "sdk"
        build_tools = sdk / "build-tools/37.0.0"
        build_tools.mkdir(parents=True)
        (sdk / "platform-tools").mkdir()
        for directory, names in ((tools, ("xcrun", "security", "codesign")),
                                 (build_tools, ("aapt2", "apksigner")), (sdk / "platform-tools", ("adb",))):
            for name in names:
                (directory / name).symlink_to(executable)

        signing = root / "signing materials"
        signing.mkdir()
        (signing / "android-release.p12").write_bytes(b"fixture keystore")
        (signing / "android-release-cert.der").write_bytes(b"fixture cert")
        (signing / "android-release.json").write_text(json.dumps({
            "alias": "fixture-alias", "storePassword": "fixture-password", "keyPassword": "fixture-key"}))
        self.state = root / "state.json"
        self.environment = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "TMPDIR": str(root),
                            # Exercise the fixture's build script even on hosts configured for remote builds.
                            "VELUNE_REMOTE_BUILD_HOST": "local",
                            "ANDROID_HOME": str(sdk), "VELUNE_DAILY_RT3_ADB": "fixture-rt3:5555",
                            "VELUNE_DAILY_IPAD_DEVICE": "fixture-ipad", "VELUNE_DAILY_IPAD_TEAM": "fixture-team",
                            "FIXTURE_STATE": str(self.state)}
        # Agents and plain shells run the installer without svc, so settings must also load from the checkout file.
        self.environment.pop("VELUNE_DAILY_ANDROID_SIGNING_DIR", None)
        (self.repo / ".svc.env.local").write_text(f"VELUNE_DAILY_ANDROID_SIGNING_DIR={signing}\n")

    @property
    def ledger(self):
        return self.repo / ".git/daily-ipad.json"

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, text=True).strip()

    def reinstall(self, target, **state):
        state = {"installed": 15, "develop": self.revision, **state}
        self.state.write_text(json.dumps(state))
        self.ledger.write_text(json.dumps({"udid": "fixture-udid", "version": "0.1.0", "build": str(state["installed"])}))
        result = subprocess.run([sys.executable, "-B", "scripts/reinstall-mobile.py", target], cwd=self.repo,
                                env=self.environment, capture_output=True, text=True, timeout=20)
        self.assertNotIn("fixture-password", result.stdout + result.stderr)
        self.assertEqual(self.git("worktree", "list", "--porcelain").count("worktree "), 1)
        return result, json.loads(self.state.read_text())

    def test_daily_tasks_are_user_visible(self):
        tasks = json.loads((SCRIPTS.parent / "svc.json").read_text())["tasks"]
        for task in ("reinstall-ipad", "reinstall-rt3"):
            self.assertEqual(tasks[task].get("audience", "all"), "all")
            self.assertIn("scripts/host_admission.py", tasks[task]["argv"])

    def test_replaces_15_with_develop_16_and_launches(self):
        for target, legacy in (("rt3", False), ("rt3", True), ("ipad", False)):
            with self.subTest(target=target, legacy_apksigner=legacy):
                result, state = self.reinstall(target, legacy_apksigner=legacy)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(state["installed"], 16)
                self.assertTrue(state["replaced"])
                self.assertTrue(state["launched"])

    def test_ipad_over_roamrun_needs_no_usb_tool(self):
        # The 12-24 daily reinstall failed asking for USB because CoreDevice listed no apps over RoamRun.
        for listed in (False, True):
            with self.subTest(apps_listed=listed):
                result, state = self.reinstall("ipad", apps_listed=listed)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotIn("USB", result.stderr)
                self.assertEqual(state["installed"], 16)
                self.assertEqual(json.loads(self.ledger.read_text())["build"], "16")

    def test_wireless_ipad_can_finish_a_transfer_longer_than_three_minutes(self):
        # Build 28 took just over three minutes to reach the paired iPad Air.
        result, state = self.reinstall("ipad", transfer_seconds=195)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(state["launched"])
        self.assertEqual(json.loads(self.ledger.read_text())["build"], "16")

    def test_ipad_without_app_list_rejects_a_process_from_another_bundle(self):
        result, state = self.reinstall("ipad", stale_process=True)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("本次安装", result.stderr)
        self.assertEqual(json.loads(self.ledger.read_text())["build"], "15")

    def test_remote_release_signing_flag_is_the_value_gradle_accepts(self):
        # The remote worker passes sign_here as "true"; Gradle and build-android.sh once compared it with "1",
        # so every remote RT3 release demanded keystore material that is deliberately kept on the Mac.
        root = SCRIPTS.parent
        self.assertIn('"true" if signing else "false"', (SCRIPTS / "remote_android.py").read_text())
        self.assertIn('VELUNE_ANDROID_SIGN_ON_MAC="$sign_here"', (SCRIPTS / "remote-android-build.sh").read_text())
        self.assertIn('VELUNE_ANDROID_SIGN_ON_MAC").orNull == "true"',
                      (root / "app/android/app/build.gradle.kts").read_text())
        self.assertIn('"${VELUNE_ANDROID_SIGN_ON_MAC:-false}" != true', (SCRIPTS / "build-android.sh").read_text())

    def test_checks_target_and_candidate_before_replacing_app(self):
        for key, value, message in (("model", "honor", "peridot"),
                                    ("wrong_cert", True, "证书"), ("concurrent_update", True, "倒退"),
                                    ("build_failure", True, "构建失败"), ("missing_launcher", True, "启动入口")):
            with self.subTest(key=key):
                result, state = self.reinstall("rt3", **{key: value})
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn(message, result.stderr)
                self.assertFalse(state.get("replaced"))

    def test_rt3_reconnects_a_wireless_link_adb_still_reports_online(self):
        # 01-01: get-state said "device" while the dropped Wi-Fi link failed the first shell command.
        result, state = self.reinstall("rt3", stale=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(state["installed"], 16)
        result, state = self.reinstall("rt3", unreachable=True)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("error: closed", result.stderr)
        self.assertFalse(state.get("replaced"))

    def test_reports_when_rt3_install_succeeds_but_unlock_is_needed_to_launch(self):
        result, state = self.reinstall("rt3", launch_blocked=True)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("版本及证书已验证", result.stderr)
        self.assertIn("解锁", result.stderr)
        self.assertEqual(state["installed"], 16)
        self.assertFalse(state.get("launched"))

    def test_expired_ipad_profile_cannot_replace_installed_app(self):
        result, state = self.reinstall("ipad", expired=True)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("描述文件", result.stderr)
        self.assertIn("过期", result.stderr)
        self.assertEqual(state["installed"], 15)
        self.assertFalse(state.get("replaced"))


if __name__ == "__main__":
    unittest.main()
