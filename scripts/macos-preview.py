#!/usr/bin/env python3
"""离屏渲染 Velune 的正式 SwiftUI 组件。"""

import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parent.parent
SOURCES = tuple(ROOT / name for name in (
    "scripts/macos-preview.swift",
    "app/mac/ReadRecovery.swift",
    "app/mac/Appearance.swift",
))
OUTPUT = ROOT / "target/macos-preview/read-recovery.png"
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
    # Keep staging and published output on the same filesystem for atomic replacement.
    with tempfile.TemporaryDirectory(prefix=".render-", dir=OUTPUT.parent) as directory:
        executable = Path(directory) / "render"
        png = Path(directory) / OUTPUT.name
        start = time.monotonic()
        subprocess.run([
            "xcrun", "swiftc", "-parse-as-library", "-warnings-as-errors",
            "-o", executable, *SOURCES,
        ], check=True)
        subprocess.run([executable, png], check=True)
        if revision() != source_revision:
            print("渲染期间源码已变化，跳过这次产物。", file=sys.stderr, flush=True)
            return False
        png.replace(OUTPUT)
    print(f"{OUTPUT}（{time.monotonic() - start:.2f} 秒）", flush=True)
    return True


def try_render(source_revision):
    try:
        return render(source_revision)
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Mac 预览失败，已有图像（若有）仍保留：{error}", file=sys.stderr, flush=True)
        return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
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
