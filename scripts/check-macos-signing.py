#!/usr/bin/env python3
"""Check slot behavior, or capture and compare signing evidence from built Mac apps."""
import argparse
import hashlib
import json
import os
import plistlib
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Event
from unittest.mock import patch

import macos_identity
import macos_signing
import macos_slots
from build_lock import FileLock
from build_source import digest

DEVELOPMENT_ID = re.compile(r"local\.velune\.development\.dev[123]")
NESTED_CODE = (
    "Contents/Frameworks/libvelune_bindings.dylib",
    "Contents/Helpers/velune",
    "Contents/Helpers/velune-quit",
    "Contents/Resources/xurl/bin/xurl",
    "Contents/Resources/HapiRelay/tunwg",
    "Contents/Resources/HapiRelay/supervisor",
)


class DevelopmentSlots(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(macos_identity, "user_home", return_value=self.root))
        self.running = self.enterContext(patch.object(macos_slots, "running_slots", return_value=set()))

    def workspaces(self, count):
        paths = [self.root / f"workspace-{index}" for index in range(count)]
        for path in paths:
            path.mkdir()
        return paths

    def identity(self, workspace, *, allocate=True):
        return macos_identity.identity(workspace, "development", allocate=allocate)["context"]

    def test_sticky_slot_is_reused_with_a_different_data_scope(self):
        first, simultaneous, later = self.workspaces(3)
        original = self.identity(first)
        self.assertRegex(original["bundleIdentifier"], DEVELOPMENT_ID)
        other = self.identity(simultaneous)
        self.assertNotEqual(original["bundleIdentifier"], other["bundleIdentifier"])
        self.assertEqual(self.identity(first), original)
        first.rmdir()
        recycled = self.identity(later)
        self.assertEqual(original["bundleIdentifier"], recycled["bundleIdentifier"])
        self.assertNotEqual(original["scope"], recycled["scope"])

    def test_full_slots_recycle_the_least_recently_used_existing_worktree(self):
        first, second, third, newcomer = self.workspaces(4)
        assigned = [self.identity(workspace) for workspace in (first, second, third)]
        self.identity(first)
        # A read-only lookup must leave the eviction order alone.
        self.assertEqual(self.identity(second, allocate=False), assigned[1])

        new_context = self.identity(newcomer)
        self.assertEqual(new_context["bundleIdentifier"], assigned[1]["bundleIdentifier"])
        self.assertNotEqual(new_context["scope"], assigned[1]["scope"])
        self.assertTrue(second.is_dir())
        with self.assertRaisesRegex(ValueError, "槽位已变化.*重新构建"):
            self.identity(second, allocate=False)
        self.assertEqual(self.identity(third, allocate=False), assigned[2])
        self.assertEqual(self.identity(second)["bundleIdentifier"], assigned[2]["bundleIdentifier"])

    def test_a_running_slot_survives_even_if_its_worktree_was_removed(self):
        first, second, third, newcomer = self.workspaces(4)
        for workspace in (first, second, third):
            self.identity(workspace)
        first.rmdir()
        self.running.return_value = {"dev1"}
        self.assertEqual(self.identity(newcomer)["bundleIdentifier"], macos_slots.BUNDLE_IDS[1])

    def test_all_running_slots_are_preserved_and_request_is_rejected(self):
        *owners, newcomer = self.workspaces(4)
        assigned = [self.identity(workspace) for workspace in owners]
        self.running.return_value = set(macos_slots.SLOTS)
        with self.assertRaisesRegex(ValueError, "都有实例在运行"):
            self.identity(newcomer)
        self.assertEqual([self.identity(workspace, allocate=False) for workspace in owners], assigned)

    def test_allocation_skips_a_launch_and_build_in_progress(self):
        first, second, third, newcomer = self.workspaces(4)
        for workspace in (first, second, third):
            self.identity(workspace)
        with FileLock(macos_slots.slot_launch_lock(macos_identity.slot_directory(), "dev1")), FileLock(
                second / "build-output/build-state/locks/macos.lock"):
            self.assertEqual(self.identity(newcomer)["bundleIdentifier"], macos_slots.BUNDLE_IDS[2])

    def test_waiting_for_launch_rechecks_its_actual_running_state(self):
        *owners, newcomer = self.workspaces(4)
        for workspace in owners:
            self.identity(workspace)
        scanned = Event()
        running = {"dev2", "dev3"}

        def detect():
            snapshot = set(running)
            scanned.set()
            return snapshot

        self.running.side_effect = detect
        with ThreadPoolExecutor(max_workers=1) as worker:
            with FileLock(macos_slots.slot_launch_lock(macos_identity.slot_directory(), "dev1")):
                request = worker.submit(self.identity, newcomer)
                self.assertTrue(scanned.wait(timeout=5))
                self.assertFalse(request.done())
                running.add("dev1")
            with self.assertRaisesRegex(ValueError, "都有实例在运行"):
                request.result(timeout=5)

    def test_invalid_slot_records_are_reclaimed(self):
        workspace, = self.workspaces(1)
        self.identity(workspace)
        record = macos_identity.slot_directory() / "dev1.json"
        for text in (json.dumps(str(workspace.resolve())), "[]", "null", "{", json.dumps({"workspace": "relative"})):
            with self.subTest(text=text):
                record.write_text(text)
                self.identity(workspace)
                self.assertEqual(json.loads(record.read_text())["workspace"], str(workspace.resolve()))

    def test_concurrent_requests_get_distinct_slots(self):
        request = """
import sys
from pathlib import Path
from unittest.mock import patch
import macos_identity
import macos_slots
sys.stdin.readline()
with patch.object(macos_identity, "user_home", return_value=Path(sys.argv[1])), \
     patch.object(macos_slots, "running_slots", return_value=set()):
    print(macos_identity.identity(Path(sys.argv[2]), "development")["bundleIdentifier"])
"""
        children = []
        try:
            for workspace in self.workspaces(3):
                children.append(subprocess.Popen(
                    [sys.executable, "-B", "-c", request, str(self.root), str(workspace)],
                    cwd=Path(__file__).resolve().parent, text=True, stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                ))
            for child in children:
                child.stdin.write("\n")
                child.stdin.flush()
            results = [child.communicate(timeout=15) for child in children]
        finally:
            for child in children:
                if child.poll() is None:
                    child.kill()
                    child.communicate()
        self.assertEqual([child.returncode for child in children], [0, 0, 0])
        self.assertCountEqual([stdout.strip() for stdout, _ in results], macos_slots.BUNDLE_IDS)
        daily = macos_identity.identity(self.root, "daily")["context"]
        self.assertEqual(daily["bundleIdentifier"], "local.velune.prototype")
        self.assertNotIn("scope", daily)


class RunningSlots(unittest.TestCase):
    def test_launch_services_limits_protection_to_development_bundle_ids(self):
        result = subprocess.CompletedProcess([], 0, '\n'.join([
            '    bundleID="local.velune.development.dev2"',
            '    bundleID="local.velune.development.dev20"',
            '    bundleID="local.velune.prototype"',
            '    bundleID="local.velune.development.dev1"',
        ]), '')
        with patch.object(macos_slots.sys, "platform", "darwin"), patch.object(
                macos_slots.subprocess, "run", return_value=result):
            self.assertEqual(macos_slots.running_slots(), {"dev1", "dev2"})


class SigningSelection(unittest.TestCase):
    def select(self, environment, *identities):
        rows = [f'  {i}) {selector} "{subject}"' for i, (selector, subject) in enumerate(identities, 1)]
        result = subprocess.CompletedProcess([], 0, "\n".join(rows), "")
        with patch.object(macos_signing.subprocess, "run", return_value=result):
            return macos_signing.signing_identity(environment)

    def test_auto_selects_only_apple_development_and_tolerates_renewal(self):
        subject = "Apple Development: Example"
        other = ("B" * 40, "Developer ID Application: Another")
        renewed = ("A" * 40, subject)
        previous = ("C" * 40, subject)
        self.assertEqual(self.select({}, other, previous), "C" * 40)
        self.assertEqual(self.select({}, other, previous, renewed), "A" * 40)
        self.assertEqual(self.select({}, renewed, previous, other), "A" * 40)

    def test_auto_prefers_a_stable_subject_and_accepts_valid_override(self):
        identities = (("A" * 40, "Apple Development: Example"), ("B" * 40, "Apple Development: Another"))
        self.assertEqual(self.select({}, *identities), "B" * 40)
        self.assertEqual(self.select({"VELUNE_CODESIGN_IDENTITY": "a" * 40}, *identities), "A" * 40)
        with self.assertRaisesRegex(ValueError, "未匹配有效"):
            self.select({"VELUNE_CODESIGN_IDENTITY": "c" * 40}, *identities)

    @unittest.skipUnless(sys.platform == "darwin", "requires macOS codesign")
    def test_skip_build_rejects_valid_ad_hoc_bundle_before_requesting_quit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            app = root / "Velune.app"
            info = macos_identity.stamp({"CFBundlePackageType": "APPL"}, root, "daily")
            binary = app / "Contents/MacOS" / info["CFBundleExecutable"]
            binary.parent.mkdir(parents=True)
            shutil.copyfile("/usr/bin/true", binary)
            binary.chmod(0o755)
            (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
            codesign("--force", "--sign", "-", app)
            codesign("--verify", "--deep", "--strict", app)
            with patch.object(macos_signing, "signing_identity", return_value="A" * 40), \
                    patch.object(macos_identity, "daily_home", return_value=root):
                installer = runpy.run_path(str(Path(__file__).with_name("install-macos.py")))
                with self.assertRaisesRegex(ValueError, "签名校验失败"):
                    installer["preflight"](app, root / "destination.app")

    def test_missing_identity_and_local_ad_hoc_both_fail(self):
        with self.assertRaisesRegex(ValueError, "Manage Certificates"):
            self.select({}, ("A" * 40, "Developer ID Application: Another"))
        for context in ({}, {"CI": "true"}):
            with self.subTest(context=context), self.assertRaisesRegex(ValueError, "40 位 SHA-1"):
                self.select(dict(context, VELUNE_CODESIGN_IDENTITY="-"))
        self.assertEqual(self.select({"VELUNE_CODESIGN_IDENTITY": "-", "CI": "true",
                                      "GITHUB_ACTIONS": "true"}), "-")


def codesign(*arguments):
    result = subprocess.run(["/usr/bin/codesign", *map(str, arguments)], capture_output=True, text=True)
    if result.returncode:
        raise ValueError(f"codesign 失败：{arguments[-1]}")
    return result.stdout + result.stderr


def capture(app):
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    identifier = info["CFBundleIdentifier"]
    executable = app / "Contents/MacOS" / info["CFBundleExecutable"]
    codesign("--verify", "--deep", "--strict", app)
    requirements = {}
    for relative in (".", *NESTED_CODE):
        path = app / relative
        codesign("--verify", "--strict", path)
        output = codesign("-d", "-r-", path)
        designated = next((line.partition("designated => ")[2] for line in output.splitlines()
                           if re.match(r"^(# )?designated => ", line)), "")
        if (not designated or re.search(r"\bcdhash\b", designated, re.IGNORECASE)
                or "anchor apple generic" not in designated or "Apple Development:" not in designated):
            raise ValueError(f"{relative} 缺少稳定的 Apple Development designated requirement")
        # Avoid writing the signing subject from the requirement to evidence or logs.
        requirements[relative] = hashlib.sha256(designated.encode()).hexdigest()
    if not DEVELOPMENT_ID.fullmatch(identifier):
        raise ValueError(f"开发 bundle id 不属于固定槽位：{identifier}")
    details = codesign("-d", "-vvvv", app)
    code_directory = re.search(r"(?m)^CDHash=([0-9a-f]+)$", details)
    if not code_directory:
        raise ValueError("主可执行文件缺少 CodeDirectory hash")
    return dict(bundleIdentifier=identifier, requirements=requirements,
                executableSHA256=digest(executable), codeDirectoryHash=code_directory[1])


def compare(first, second, expect_changed_executable):
    if first["bundleIdentifier"] != second["bundleIdentifier"]:
        raise ValueError("两次构建的 bundle id 不同")
    if first["requirements"] != second["requirements"]:
        raise ValueError("两次构建的 designated requirement 不同")
    if expect_changed_executable and (first["executableSHA256"] == second["executableSHA256"]
                                      or first["codeDirectoryHash"] == second["codeDirectoryHash"]):
        raise ValueError("两次构建未产生不同的可执行代码签名")


def recycle(app, temporary_root):
    """Restamp one actual bundle for two detached worktrees with a private slot registry."""
    with tempfile.TemporaryDirectory(prefix="slot-handoff-", dir=temporary_root) as directory, patch.object(
            macos_identity, "user_home", return_value=Path(directory) / "user"):
        root = Path(directory)
        signer = macos_signing.signing_identity(os.environ)
        fixture = root / "Handoff.app"
        copy_flag = "-cR" if app.stat().st_dev == root.stat().st_dev else "-R"
        subprocess.run(["/bin/cp", copy_flag, str(app), str(fixture)], check=True)
        plist = fixture / "Contents/Info.plist"
        base = plistlib.loads(plist.read_bytes())
        evidence = []
        scopes = []
        git = ["git", "-C", str(macos_identity.ROOT), "worktree"]
        for name in ("first", "second"):
            workspace = root / name
            subprocess.run([*git, "add", "--detach", "--quiet", str(workspace), "HEAD"], check=True)
            try:
                stamped = macos_identity.stamp(base, workspace, "development")
                scopes.append(stamped["VeluneExecutionContext"]["scope"])
                plist.write_bytes(plistlib.dumps(stamped))
                codesign("--force", "--sign", signer, fixture)
                evidence.append(capture(fixture))
            finally:
                subprocess.run([*git, "remove", str(workspace)], check=True)
        if scopes[0] == scopes[1]:
            raise ValueError("不同工作树被分配到相同数据 scope")
        compare(*evidence, expect_changed_executable=False)
        print(f"PASS 两个 Git 工作树先后使用 {evidence[0]['bundleIdentifier']}，DR 相同且数据 scope 不同")


def main():
    parser = argparse.ArgumentParser()
    actions = parser.add_subparsers(dest="action")
    record = actions.add_parser("record")
    record.add_argument("app", type=Path)
    comparison = actions.add_parser("compare")
    comparison.add_argument("first", type=Path)
    comparison.add_argument("second", type=Path)
    comparison.add_argument("--expect-changed-executable", action="store_true")
    handoff = actions.add_parser("recycle")
    handoff.add_argument("app", type=Path)
    handoff.add_argument("--temporary-root", required=True, type=Path)
    args = parser.parse_args()
    if args.action == "record":
        print(json.dumps(capture(args.app), indent=2))
    elif args.action == "compare":
        compare(json.loads(args.first.read_text()), json.loads(args.second.read_text()),
                args.expect_changed_executable)
        print("PASS bundle id 与所有 designated requirement 完全一致")
    elif args.action == "recycle":
        recycle(args.app, args.temporary_root)
    else:
        unittest.main(argv=[sys.argv[0]])


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError) as error:
        sys.exit(str(error))
