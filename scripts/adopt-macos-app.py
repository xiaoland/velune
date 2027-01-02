#!/usr/bin/env python3
"""Turn a Mac app built elsewhere (GitHub CI) into this worktree's development build.

CI signs ad-hoc and stamps the runner's own worktree scope. Rebind the bundle to this
worktree's signing slot and sign it with the local identity; nothing is compiled. The
launcher's window helper, unpacked beside the app, is kept for macos-dev.py to use.

Usage: python3 scripts/adopt-macos-app.py <Velune Dev.app>
"""
import argparse
import json
import os
import plistlib
import shutil
import subprocess
import tempfile
from pathlib import Path

import macos_identity
from build_lock import FileLock
from macos_signing import signing_identity

ROOT = Path(__file__).resolve().parent.parent
MACH_O = (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe")


def ad_hoc_code(bundle, main):
    """Nested executables and libraries whose signature came from the build machine."""
    for path in sorted(bundle.rglob("*")):
        if path == main or path.is_symlink() or not path.is_file():
            continue
        with path.open("rb") as stream:
            if stream.read(4) not in MACH_O:
                continue
        details = subprocess.run(["codesign", "-dv", str(path)], capture_output=True, text=True)
        if "Signature=adhoc" in details.stderr:
            yield path


def keep_launcher_helper(source, workspace):
    for helper in source.parent.glob("macos-dev-native-*"):
        tools = workspace / "build-output/tools"
        tools.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(helper, tools / helper.name)


def adopt(source, workspace):
    macos_identity.validate_bundle(source, "development")
    certificate = signing_identity(os.environ)
    destination = macos_identity.app_bundle_path(workspace, "dev")
    destination.parent.mkdir(parents=True, exist_ok=True)
    lock = FileLock(workspace / "build-output/build-state/locks/macos.lock")
    with lock, tempfile.TemporaryDirectory(prefix=".adopt-", dir=destination.parent) as staging:
        bundle = Path(staging) / destination.name
        subprocess.run(["ditto", str(source), str(bundle)], check=True)
        plist = bundle / "Contents/Info.plist"
        info = macos_identity.stamp(plistlib.loads(plist.read_bytes()), workspace, "development")
        plist.write_bytes(plistlib.dumps(info))
        manifest = bundle / "Contents/Resources/build-manifest.json"
        described = json.loads(manifest.read_text())
        described["execution_context"] = info["VeluneExecutionContext"]
        manifest.write_text(json.dumps(described, ensure_ascii=False, indent=2) + "\n")
        main = bundle / "Contents/MacOS" / info["CFBundleExecutable"]
        for path in (*ad_hoc_code(bundle, main), bundle):
            subprocess.run(["codesign", "--force", "--sign", certificate, str(path)], check=True)
        subprocess.run(["codesign", "--verify", "--deep", "--strict", str(bundle)], check=True)
        if destination.exists():
            shutil.rmtree(destination)
        bundle.rename(destination)
    keep_launcher_helper(source, workspace)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("app", type=Path)
    print(adopt(parser.parse_args().app.resolve(), ROOT))


if __name__ == "__main__":
    main()
