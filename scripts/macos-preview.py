#!/usr/bin/env python3

import argparse
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from build_gate import admit
from macos_identity import DEVELOPMENT_TEMP, require_gui_location

ROOT = Path(__file__).resolve().parent.parent
SOURCES = tuple(ROOT / name for name in (
    "scripts/macos-preview.swift",
    "app/mac/L10n.swift",
    "app/mac/Conversation/ReadRecovery.swift",
    "app/mac/Appearance.swift",
))
OUTPUT = ROOT / "build-output/macos-preview/read-recovery.png"
POLL_INTERVAL = 0.25


def revision():
    stamps = []
    for path in SOURCES:
        try:
            stat = path.stat()
        except FileNotFoundError:
            stamps.append(None)
        else:
            stamps.append((stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns))
    return tuple(stamps)


def render(source_revision):
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="velune-mac-preview-", dir=DEVELOPMENT_TEMP) as directory:
        root = Path(directory).resolve()
        contents = root / "Velune Preview.app/Contents"
        executable = contents / "MacOS/render"
        executable.parent.mkdir(parents=True)
        (contents / "Info.plist").write_bytes(plistlib.dumps({
            "CFBundleExecutable": executable.name,
            "CFBundleIdentifier": "app.velune.component-preview",
            "CFBundlePackageType": "APPL",
            "LSBackgroundOnly": True,
        }))
        png = root / OUTPUT.name
        private_home = root / "home"
        private_home.mkdir(mode=0o700)
        start = time.monotonic()
        # The watcher must not hold a build lock or a memory lease between edits.
        compiler = [
            "xcrun", "swiftc", "-parse-as-library", "-warnings-as-errors", "-DVELUNE_STANDALONE_SCRIPT",
            "-module-cache-path", root / "modules", "-o", executable, *SOURCES,
        ]
        subprocess.run(admit(compiler, "preview-macos", cost=2), check=True)
        policy = f'''(version 1)
            (allow default)
            (deny network*)
            (deny file-write*)
            (allow file-write* (subpath {json.dumps(str(root))}) (literal "/dev/null"))
        '''
        env = {key: os.environ[key] for key in ("LANG", "LC_ALL") if key in os.environ}
        env.update(HOME=str(private_home), CFFIXED_USER_HOME=str(private_home),
                   TMPDIR=str(root), TMP=str(root), TEMP=str(root))
        require_gui_location(executable, root)
        subprocess.run(["/usr/bin/sandbox-exec", "-p", policy, executable, png], env=env, cwd=root, check=True)
        # Stage next to the published output for atomic replacement across volumes.
        with tempfile.TemporaryDirectory(prefix=".render-", dir=OUTPUT.parent) as staging:
            published = Path(staging) / OUTPUT.name
            shutil.copyfile(png, published)
            if revision() != source_revision:
                print("渲染期间源码已变化，跳过这次产物。", file=sys.stderr, flush=True)
                return False
            published.replace(OUTPUT)
    print(f"{OUTPUT}（{time.monotonic() - start:.2f} 秒）", flush=True)
    return True


def try_render(source_revision):
    try:
        return render(source_revision)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Mac 预览失败，已有图像（若有）仍保留：{error}", file=sys.stderr, flush=True)
        return False


def main():
    parser = argparse.ArgumentParser(description='离屏渲染 Velune 的正式 AppKit 组件。')
    parser.add_argument("--watch", action="store_true", help="源码变更后再次生成预览")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("Mac 预览需要 macOS 和 Swift 工具链")
    if not args.watch:
        return 0 if try_render(revision()) else 1

    last_attempt = None
    print("正在监听 Mac 预览源码。按 Ctrl-C 退出。", flush=True)
    while True:
        source_revision = revision()
        if source_revision != last_attempt:
            last_attempt = source_revision
            try_render(source_revision)
        time.sleep(POLL_INTERVAL)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
