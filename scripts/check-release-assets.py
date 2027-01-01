#!/usr/bin/env python3

import hashlib
import io
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from datetime import datetime
from pathlib import Path

from release_assets import ANDROID_CERTIFICATE, select_remote_baseline

SCRIPTS = Path(__file__).resolve().parent
VERSION = (SCRIPTS.parent / "version.txt").read_text(encoding="utf-8").strip()
TAG = f"v{VERSION}"
COMMIT = "a" * 40
BUILD_NUMBER = 37


class ReleaseIdentityTest(unittest.TestCase):
    def test_retry_requires_the_original_tag_and_typed_build_identity(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        scripts = root / "scripts"
        scripts.mkdir()
        for name in ("version.py", "release-run.py", "release_assets.py"):
            shutil.copy(SCRIPTS / name, scripts)

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

        git("init", "-q")
        git("config", "user.name", "Fixture")
        git("config", "user.email", "fixture@example.invalid")
        (root / "version.txt").write_text(VERSION)
        git("add", "version.txt")
        git("commit", "-qm", "release")
        git("branch", TAG)
        commit = git("rev-parse", "HEAD")
        metadata = root / "release.json"
        identity = dict(tag=TAG, source_commit=commit, version=VERSION, build_number=BUILD_NUMBER)

        def invoke(command, *args, ok=False):
            result = subprocess.run([sys.executable, scripts / "release-run.py", command, "--tag", TAG, *args],
                                    cwd=root, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0 if ok else 2, result.stderr)
            if ok and command == "verify":
                self.assertEqual(json.loads(result.stdout), identity)
            elif not ok:
                self.assertFalse(result.stdout)
                self.assertNotIn("Traceback", result.stderr)
                self.assertIn("release run:", result.stderr)

        write = ("write", "--output", metadata, "--commit", commit, "--run-id", "42",
                 "--run-number", "5", "--build-number", str(BUILD_NUMBER))
        verify = ("verify", "--metadata", metadata)
        invoke(*write)
        self.assertFalse(metadata.exists())
        metadata.write_text(json.dumps(identity))
        invoke(*verify)
        git("branch", f"refs/tags/{TAG}")
        invoke(*verify)
        git("tag", "-a", TAG, "-m", "release")
        invoke(*write, ok=True)
        identity.update(workflow_run_id="42", workflow_run_number="5")
        invoke(*verify, ok=True)
        for invalid in ([], dict(identity, build_number="37"), dict(identity, build_number=True),
                        dict(identity, build_number=2_100_000_001), dict(identity, source_commit="0" * 40)):
            with self.subTest(invalid=invalid):
                metadata.write_text(json.dumps(invalid))
                invoke(*verify)


class ReleaseBaselineTest(unittest.TestCase):
    cutoff = datetime.fromisoformat("2026-11-28T09:00:00Z")

    def release(self, tag, published, *, draft=False):
        return {
            "tag_name": tag, "draft": draft, "published_at": published,
            "assets": [{
                "name": f"Velune-{tag}-macOS-arm64.zip", "state": "uploaded",
                "digest": "sha256:" + "c" * 64,
            }],
        }

    def test_selects_latest_public_ancestor_available_at_candidate_time(self):
        older = self.release("v0.1.0-alpha.1", "2026-11-21T03:00:00Z")
        baseline = self.release("v0.1.0-alpha.2", "2026-11-28T05:00:00Z")
        draft = self.release("v0.1.0-alpha.3", None, draft=True)
        later = self.release("v0.1.0-alpha.4", "2026-11-28T10:00:00Z")
        unrelated = self.release("v0.1.0-beta.1", "2026-11-28T08:00:00Z")
        releases = [older, unrelated, later, draft, baseline]
        tags = {release["tag_name"] for release in releases if release is not unrelated}
        self.assertEqual(select_remote_baseline(iter(releases), tags, self.cutoff), {
            "tag": "v0.1.0-alpha.2", "version": "0.1.0-alpha.2",
            "artifact": "Velune-v0.1.0-alpha.2-macOS-arm64.zip", "sha256": "c" * 64,
        })

    def test_rejects_missing_asset_on_preceding_release_without_falling_back(self):
        older = self.release("v0.1.0-alpha.1", "2026-11-21T03:00:00Z")
        baseline = self.release("v0.1.0-alpha.2", "2026-11-28T05:00:00Z")
        baseline["assets"].clear()
        with self.assertRaisesRegex(ValueError, "must have one uploaded"):
            select_remote_baseline([older, baseline], {older["tag_name"], baseline["tag_name"]}, self.cutoff)

    def test_rejects_unverified_asset_and_missing_public_ancestor(self):
        baseline = self.release("v0.1.0-alpha.2", "2026-11-28T05:00:00Z")
        baseline["assets"][0]["digest"] = None
        with self.assertRaisesRegex(ValueError, "lacks a valid published SHA-256"):
            select_remote_baseline([baseline], {baseline["tag_name"]}, self.cutoff)
        with self.assertRaisesRegex(ValueError, "no published release"):
            select_remote_baseline([baseline], set(), self.cutoff)


class ReleaseAssetsTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "release"
        self.root.mkdir()
        self.identity = {
            "tag": TAG, "version": VERSION, "source_commit": COMMIT, "build_number": BUILD_NUMBER,
        }
        self.identity_path = self.root / "release-build.json"
        self.write_record(self.identity_path, self.identity)
        self.android = self.add_binary(f"Velune-{TAG}-android-arm64.apk", "android", "arm64")
        self.add_binary(f"Velune-{TAG}-macOS-arm64.zip", "macos", "arm64")
        self.add_binary(f"Velune-{TAG}-macOS-x86_64.zip", "macos", "x86_64")
        self.source = self.make_source_package(Path(temporary.name) / "candidate.tar.gz")

    def write_record(self, path, record):
        path.write_text(json.dumps(record), encoding="utf-8")

    def update_record(self, asset, **changes):
        path = self.root / f"{asset.name}.build.json"
        record = json.loads(path.read_text(encoding="utf-8"))
        self.write_record(path, {**record, **changes})

    def add_binary(self, name, platform, architecture):
        asset = self.root / name
        asset.write_bytes(name.encode())
        record = {
            **self.identity, "artifact": name, "platform": platform, "architecture": architecture,
            "binary_version": VERSION, "sha256": hashlib.sha256(asset.read_bytes()).hexdigest(),
        }
        if platform == "android":
            record["certificate_sha256"] = ANDROID_CERTIFICATE
        self.write_record(self.root / f"{name}.build.json", record)
        return asset

    def make_source_package(self, archive):
        manifest = json.dumps({
            "source_tag": TAG, "source_commit": COMMIT, "corresponding_platforms": ["macos", "android"],
        }).encode()
        with tarfile.open(archive, "w:gz") as tar:
            member = tarfile.TarInfo(f"velune-{TAG}/SOURCE-ARCHIVE.json")
            member.size = len(manifest)
            tar.addfile(member, io.BytesIO(manifest))
        subprocess.run(
            [sys.executable, "-I", str(SCRIPTS / "package-release.py"), "source", "--input", str(archive),
             "--output-dir", str(self.root), "--tag", TAG, "--version", VERSION, "--commit", COMMIT,
             "--build-number", str(BUILD_NUMBER), "--arch", "all"],
            check=True, capture_output=True, text=True,
        )
        return self.root / f"velune-{TAG}-source.tar.gz"

    def prepare(self):
        return subprocess.run(
            [sys.executable, str(SCRIPTS / "release_assets.py"), "prepare-upload", "--directory", str(self.root),
             "--tag", TAG, "--version", VERSION, "--commit", COMMIT, "--build-number", str(BUILD_NUMBER)],
            capture_output=True, text=True,
        )

    def assert_rejected(self, diagnostic):
        result = self.prepare()
        self.assertEqual(result.returncode, 2)
        self.assertIn(diagnostic, result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertFalse((self.root / "SHA256SUMS.txt").exists())

    def test_complete_set_and_checksums(self):
        expected = sorted(self.root.iterdir())
        result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stderr)
        checksum_file = self.root / "SHA256SUMS.txt"
        self.assertEqual(sorted(map(Path, result.stdout.splitlines())), sorted([*expected, checksum_file]))
        expected_lines = [
            f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  {asset.name}" for asset in expected
        ]
        self.assertEqual(checksum_file.read_text(encoding="utf-8").splitlines(), expected_lines)
        self.assertEqual(self.prepare().stdout, result.stdout)

    def test_rejects_unexpected_file(self):
        (self.root / "diagnostics.log").write_text("unexpected", encoding="utf-8")
        self.assert_rejected("unexpected=['diagnostics.log']")

    def test_rejects_missing_binary(self):
        self.android.unlink()
        self.assert_rejected(f"missing=['{self.android.name}']")

    def test_rejects_changed_binary(self):
        self.android.write_bytes(b"different")
        self.assert_rejected(f"{self.android.name}.build.json has an unexpected sha256")

    def test_rejects_wrong_certificate(self):
        self.update_record(self.android, certificate_sha256="b" * 64)
        self.assert_rejected("unexpected certificate_sha256")

    def test_rejects_incomplete_source_coverage(self):
        self.update_record(self.source, corresponding_platforms=["macos"])
        self.assert_rejected("unexpected corresponding_platforms")

    def test_rejects_wrong_release_build_number(self):
        self.write_record(self.identity_path, {**self.identity, "build_number": BUILD_NUMBER + 1})
        self.assert_rejected("release-build.json has an unexpected build_number")


if __name__ == "__main__":
    unittest.main()
