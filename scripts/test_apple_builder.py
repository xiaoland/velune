"""Check dispatch with an isolated repository, without launching the application or toolchain."""
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from apple_builder import producer
from remote_apple_worker import artifact_path


class AppleBuilderTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        self.mac = SimpleNamespace(platform="macos", profile="release", purpose="daily",
                                   reuse_macos_build=True, rebuild=False)
        self.ios = SimpleNamespace(platform="ios", profile="dev", ios_sdk="iphoneos", ios_native_only=False)
        self.command = ["bash", "scripts/build-macos.sh", "--profile", "release", "--purpose", "daily"]
        self.ios_command = ["--", "bash", "scripts/build-ios.sh", "iphoneos", "--profile", "dev", "--", "-quiet"]
        self.path = str(self.root / "provider with spaces")
        Path(self.path).touch(mode=0o700)

    def test_local_selection_and_rebuild(self):
        self.assertIsNone(producer(self.root, self.mac, self.command, {}))
        subprocess.run(["git", "config", "--local", "velune.appleBuilder", self.path], cwd=self.root, check=True)
        self.mac.rebuild = True
        self.assertEqual(producer(self.root, self.mac, self.command, {}),
                         [self.path, "macos", "release", "daily", "--rebuild"])
        self.assertIsNone(producer(self.root, self.mac, self.command, {"VELUNE_APPLE_BUILDER": ""}))
        self.assertIsNone(producer(self.root, self.mac, self.command, {"CI": "true"}))
        self.assertIsNone(producer(self.root, self.mac, ["bash", "another.sh"], {}))

    def test_device_arguments_and_exclusions(self):
        env = {"VELUNE_APPLE_BUILDER": self.path}
        self.assertEqual(producer(self.root, self.ios, self.ios_command, env),
                         [self.path, "ios", "dev", "iphoneos", "-quiet"])
        self.ios.ios_native_only = True
        self.assertIsNone(producer(self.root, self.ios, self.ios_command, env))
        self.ios.ios_native_only = False
        self.ios.ios_sdk = "iphonesimulator"
        self.assertIsNone(producer(self.root, self.ios, self.ios_command, env))

    def test_misconfiguration_cannot_fall_back_to_local_compile(self):
        with self.assertRaises(ValueError):
            producer(self.root, self.mac, self.command, {"VELUNE_APPLE_BUILDER": "./missing"})

    def test_release_fetch_never_reads_debug_objects(self):
        for target in ("aarch64-apple-darwin", "aarch64-apple-ios"):
            self.assertEqual(artifact_path(target, "release").parts[1], "release")
            self.assertEqual(artifact_path(target).parts[1], "debug")


if __name__ == "__main__":
    unittest.main()
