#!/usr/bin/env python3
import argparse
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import plistlib
import subprocess
import tempfile
import unittest
from datetime import datetime
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("ios_acceptance", Path(__file__).with_name("ios-acceptance.py"))
acceptance = importlib.util.module_from_spec(spec)
spec.loader.exec_module(acceptance)


class DeviceSelectionTests(unittest.TestCase):
    def test_shared_device_name_needs_an_unambiguous_identifier(self):
        first = dict(name="iPad", identifier="device-1", udid="udid-1", paired=True)
        second = dict(name="iPad", identifier="device-2", udid="udid-2", paired=True)
        with patch.object(acceptance, "connected_devices", return_value=[first, second]):
            with self.assertRaisesRegex(SystemExit, "多台"):
                acceptance.resolve_device("iPad")
            self.assertEqual(acceptance.resolve_device("udid-2"), second)
            self.assertEqual(acceptance.resolve_device("device-1"), first)


class DeploymentTests(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory())
        self.directory = Path(scratch)
        self.product = self.directory / "Build/Products/Debug-iphoneos/Velune.app"
        self.installed = self.directory / "Installed.app"
        for bundle in (self.product, self.installed):
            (bundle / "_CodeSignature").mkdir(parents=True)
            self.write_bundle_id(bundle, acceptance.APP)
            (bundle / "Velune").write_text(bundle.name)
            self.write_envelope(bundle)
        self.device = {"identifier": "test-device", "udid": "test-udid", "name": "iPad", "tunnel": "connected"}
        self.args = argparse.Namespace(device=None, no_build=True, force_install=False, app_id=acceptance.APP)
        self.actions = []
        self.nonce = None
        self.proof = "match"
        self.launch_failure = None
        self.profile = {}
        self.signature_valid = True
        self.enterContext(patch.dict(os.environ, VELUNE_IOS_DERIVED_DATA=str(self.directory)))
        self.enterContext(patch.object(acceptance, "resolve_device", return_value=self.device))
        self.enterContext(patch.object(acceptance, "prepare_install_bundle", return_value=self.installed))
        self.enterContext(patch.object(acceptance, "devicectl", side_effect=self.devicectl))
        self.enterContext(patch.object(acceptance.time, "sleep"))
        self.enterContext(patch.object(acceptance.subprocess, "run", side_effect=self.verify))
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))

    def write_envelope(self, bundle, entry=None):
        if entry is None:
            entry = {"hash2": hashlib.sha256(b"sample resource").digest()}
        data = plistlib.dumps({"files2": {"Velune.debug.dylib": entry}})
        (bundle / "_CodeSignature/CodeResources").write_bytes(data)

    def write_bundle_id(self, bundle, app):
        (bundle / "Info.plist").write_bytes(plistlib.dumps({
            "CFBundleExecutable": "Velune",
            "CFBundleIdentifier": app,
        }))

    def verify(self, command, **kwargs):
        if command[:4] == ["security", "cms", "-D", "-i"]:
            return subprocess.CompletedProcess(command, 0, stdout=plistlib.dumps(self.profile))
        self.assertEqual(command[:4], ["codesign", "--verify", "--deep", "--strict"])
        return subprocess.CompletedProcess(command, int(not self.signature_valid))

    def devicectl(self, *command, **kwargs):
        self.assertEqual(command[command.index("--device") + 1], self.device["identifier"])
        if "--timeout" in command:
            self.assertGreaterEqual(int(command[command.index("--timeout") + 1]), 5)
        if command[:2] == ("device", "install"):
            self.actions.append("install")
        elif command[:3] == ("device", "process", "launch"):
            if "--environment-variables" in command:
                self.actions.append("probe")
                self.nonce = json.loads(command[command.index("--environment-variables") + 1])[
                    "VELUNE_ACCEPTANCE_DEPLOYMENT_NONCE"
                ]
                self.assertEqual(command[-2:], (self.args.app_id, "--acceptance"))
                if self.launch_failure:
                    domain, code = self.launch_failure
                    output = Path(command[command.index("--json-output") + 1])
                    output.write_text(json.dumps({"error": {
                        "domain": "com.apple.dt.CoreDeviceError", "code": 10002,
                        "userInfo": {"NSUnderlyingError": {"error": {"domain": domain, "code": code}}},
                    }}))
                    return subprocess.CompletedProcess(command, 1, "", "device denied launch\n")
            else:
                self.actions.append("launch")
                self.assertEqual(command[-3:], (self.args.app_id, "--acceptance", "-q"))
                if self.launch_failure == ("FBSOpenApplicationErrorDomain", 3):
                    raise SystemExit("device denied launch")
        elif command[:3] == ("device", "copy", "from"):
            self.actions.append("read")
            self.assertEqual(command[command.index("--domain-identifier") + 1], self.args.app_id)
            if self.proof == "unavailable":
                return subprocess.CompletedProcess(command, 1)
            stale_reply = self.proof == "stale" or (self.proof == "stale-then-match" and self.actions.count("read") == 1)
            nonce = "previous-nonce" if stale_reply else self.nonce
            identities = acceptance.signed_bundle_identity(self.installed, self.args.app_id)
            if self.proof == "different":
                identities[1] = "different signed resources"
            destination = Path(command[command.index("--destination") + 1])
            bundle_id = "wrong.bundle.id" if self.proof == "wrong-app" else self.args.app_id
            with destination.open("x") as file:
                file.write("\n".join([nonce, bundle_id, *identities]))
        else:
            self.fail(f"Unexpected command {command}")
        return subprocess.CompletedProcess(command, 0)

    def deploy(self):
        self.actions.clear()
        acceptance.deploy(self.args)
        return self.actions

    def test_only_current_process_proof_skips_install(self):
        self.assertEqual(self.deploy(), ["install", "launch"])
        self.assertEqual(self.deploy(), ["probe", "read"])
        previous_nonce = self.nonce
        self.assertEqual(self.deploy(), ["probe", "read"])
        self.assertNotEqual(previous_nonce, self.nonce)
        acceptance.prepare_install_bundle.assert_called_once()

    def test_security_denial_after_successful_install_does_not_reinstall_on_retry(self):
        self.launch_failure = ("FBSOpenApplicationErrorDomain", 3)
        with self.assertRaisesRegex(SystemExit, "device denied launch"):
            self.deploy()
        self.assertEqual(self.actions, ["install", "launch"])
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(SystemExit, "开发者信任"):
                self.deploy()
        self.assertEqual(self.actions, ["probe"])

    def test_missing_app_still_reinstalls(self):
        self.deploy()
        self.launch_failure = ("NSOSStatusErrorDomain", -10814)
        self.assertEqual(self.deploy(), ["probe", "install", "launch"])

    def test_unavailable_device_stops_before_build(self):
        self.device["tunnel"] = "unavailable"
        self.args.no_build = False
        with self.assertRaisesRegex(SystemExit, "当前不可用"):
            self.deploy()
        acceptance.subprocess.run.assert_not_called()
        acceptance.devicectl.assert_not_called()

    def test_relative_derived_data_is_resolved_from_repository(self):
        with patch.object(acceptance, "ROOT", str(self.directory.parent)):
            with patch.dict(os.environ, VELUNE_IOS_DERIVED_DATA=self.directory.name):
                self.assertEqual(self.deploy(), ["install", "launch"])
                acceptance.prepare_install_bundle.assert_called_once()
                self.assertEqual(acceptance.prepare_install_bundle.call_args.args[0], self.product)

    def test_retries_stale_proof_and_accepts_new_nonce(self):
        self.deploy()
        self.proof = "stale-then-match"
        self.assertEqual(self.deploy(), ["probe", "read", "read"])
        acceptance.prepare_install_bundle.assert_called_once()

    def test_nested_signing_requirement_disables_reuse(self):
        self.write_envelope(self.installed, {"cdhash": b"hash", "requirement": "identifier nested"})
        self.assertEqual(self.deploy(), ["install", "launch"])
        self.assertEqual(self.deploy(), ["install", "launch"])

    def test_stale_missing_or_different_proof_reinstalls(self):
        self.deploy()
        for proof, reads in (("stale", 3), ("unavailable", 3), ("different", 1), ("wrong-app", 1)):
            with self.subTest(proof=proof):
                self.proof = proof
                self.assertEqual(self.deploy(), ["probe", *(["read"] * reads), "install", "launch"])

    def test_changed_source_or_failed_local_verification_reinstalls(self):
        self.deploy()
        self.write_envelope(self.product, {"hash2": hashlib.sha256(b"new resources").digest()})
        self.assertEqual(self.deploy(), ["install", "launch"])
        self.signature_valid = False
        self.assertEqual(self.deploy(), ["install", "launch"])

    def test_force_install_and_other_device_do_not_probe(self):
        self.deploy()
        self.args.force_install = True
        self.assertEqual(self.deploy(), ["install", "launch"])
        self.args.force_install = False
        self.device["identifier"] = "another-device"
        self.assertEqual(self.deploy(), ["install", "launch"])

    def test_wrong_product_is_rejected_before_install(self):
        self.args.app_id = acceptance.APP + ".isolated"
        with self.assertRaisesRegex(SystemExit, "待安装 App 标识"):
            self.deploy()
        acceptance.prepare_install_bundle.assert_not_called()
        acceptance.devicectl.assert_not_called()

    def test_profile_rejection_precedes_install(self):
        (self.product / "embedded.mobileprovision").touch()
        self.profile = {"ExpirationDate": datetime(2000, 1, 1), "ProvisionedDevices": [self.device["udid"]]}
        with self.assertRaisesRegex(SystemExit, "描述文件已过期"):
            self.deploy()
        self.profile["ExpirationDate"] = datetime(2099, 1, 1)
        self.profile["ProvisionedDevices"] = ["another-device"]
        with self.assertRaisesRegex(SystemExit, "描述文件未包含这台设备"):
            self.deploy()
        acceptance.prepare_install_bundle.assert_not_called()
        acceptance.devicectl.assert_not_called()
        self.profile["ProvisionedDevices"] = [self.device["udid"]]
        self.assertEqual(self.deploy(), ["install", "launch"])

    def test_isolated_bundle_reuses_its_own_receipt_and_app_container(self):
        self.assertEqual(self.deploy(), ["install", "launch"])
        daily_receipt = next(self.product.parent.glob(".velune-install-*.json"))
        daily_contents = daily_receipt.read_bytes()
        self.args.app_id = acceptance.APP + ".isolated"
        for bundle in (self.product, self.installed):
            self.write_bundle_id(bundle, self.args.app_id)
        self.assertEqual(self.deploy(), ["install", "launch"])
        self.assertEqual(self.deploy(), ["probe", "read"])
        self.assertEqual(daily_receipt.read_bytes(), daily_contents)
        self.assertEqual(len(list(self.product.parent.glob(".velune-install-*.json"))), 2)

    def test_simulator_uses_its_own_container_and_notification(self):
        self.args.simulator = "isolated-simulator"
        self.args.steps = '[{"op":"dump","name":"state"}]'
        self.args.out = str(self.directory / "evidence")
        self.args.timeout = 2
        container = self.directory / "sim-data"
        files = container / "Documents/acceptance"
        files.mkdir(parents=True)
        (files / "log.txt").write_text("old done\n")

        def simctl(*command):
            if command[0] == "get_app_container":
                self.assertEqual(command[1:], ("isolated-simulator", self.args.app_id, "data"))
                return str(container)
            self.assertEqual(command, ("spawn", "isolated-simulator", "notifyutil", "-p", self.args.app_id + ".acceptance"))
            self.assertEqual(json.loads((files / "request.json").read_text()), [{"op": "dump", "name": "state"}])
            (files / "log.txt").write_text("old done\nnew dump state\nnew done\n")
            (files / "state.json").write_text('{}')

        with patch.object(acceptance, "simctl", side_effect=simctl):
            acceptance.run(self.args)
        self.assertEqual((Path(self.args.out) / "state.json").read_text(), '{}')
        acceptance.devicectl.assert_not_called()

    def test_dump_requires_a_receipt_from_this_run(self):
        self.args.steps = '[{"op":"dump"}]'
        self.args.out = str(self.directory / "evidence")
        self.args.timeout = 2
        previous = "old dump state\nold done\n"
        logs = iter([previous, previous + "run dump failed state: write error\nrun done\n"])

        def copy_log(device, source, destination, app):
            self.assertEqual(source, "Documents/acceptance/log.txt")
            Path(destination).write_text(next(logs))
            return True

        acceptance.devicectl.side_effect = None
        with patch.object(acceptance, "copy_from", side_effect=copy_log), self.assertRaisesRegex(SystemExit, "本轮驱动未写出 state.json"):
            acceptance.run(self.args)

    def test_isolated_run_posts_to_the_same_app_as_its_copies(self):
        self.args.app_id = acceptance.APP + ".isolated"
        self.args.steps = '[{"op":"dump","name":"state"}]'
        self.args.out = str(self.directory / "evidence")
        self.args.timeout = 2
        requested = False

        def device_call(*command, **kwargs):
            nonlocal requested
            if command[1] == "copy":
                self.assertEqual(command[command.index("--domain-identifier") + 1], self.args.app_id)
                if command[2] == "from":
                    name = Path(command[command.index("--source") + 1]).name
                    result = Path(command[command.index("--destination") + 1])
                    result.write_text("run dump state\nrun done\n" if name == "log.txt" and requested else "")
            else:
                self.assertEqual(command[1:3], ("notification", "post"))
                self.assertEqual(command[command.index("--name") + 1], self.args.app_id + ".acceptance")
                requested = True
            return subprocess.CompletedProcess(command, 0)

        acceptance.devicectl.side_effect = device_call
        acceptance.run(self.args)
        self.assertTrue((Path(self.args.out) / "state.json").is_file())


if __name__ == "__main__":
    unittest.main()
