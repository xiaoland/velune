#!/usr/bin/env python3
"""Exercise the real clickable, scrollable and reorder handlers together in the debug gallery."""

import argparse
import os
import subprocess
import time
from pathlib import Path
from xml.etree import ElementTree

from android_capture import bounds

FIRST = "发布前检查清单"
SECOND = "整理本周发布计划"
RESTORE = "恢复自动排序"
PACKAGE = "app.velune.android"


def check(serial, output):
    def adb(*args):
        return subprocess.check_output(["adb", "-s", serial, *map(str, args)], timeout=60)

    if adb("shell", "getprop", "ro.kernel.qemu").strip() != b"1":
        raise ValueError("只允许在已经启动的隔离测试模拟器上检查")
    component = PACKAGE + "/.GalleryActivity"
    if b"GalleryActivity" not in adb("shell", "cmd", "package", "resolve-activity", "--brief", "-n", component):
        raise ValueError("模拟器上缺少带有 GalleryActivity 的调试版")
    output.mkdir(parents=True, exist_ok=True)
    remote = f"/data/local/tmp/session-order-{os.getpid()}.xml"

    def capture(name, *labels):
        deadline = time.monotonic() + 28
        controls = {}
        while True:
            result = adb("shell", "uiautomator", "dump", remote)
            if b"dumped" in result:
                data = adb("exec-out", "cat", remote)
                controls = {}
                for node in ElementTree.fromstring(data).iter("node"):
                    if node.get("package") != PACKAGE:
                        continue
                    label = node.get("text") or node.get("content-desc")
                    if label:
                        left, top, right, bottom = bounds(node)
                        controls[label] = ((left + right) // 2, (top + bottom) // 2)
                (output / f"{name}.xml").write_bytes(data)
                if all(label in controls for label in labels):
                    (output / f"{name}.png").write_bytes(adb("exec-out", "screencap", "-p"))
                    return controls
            if time.monotonic() >= deadline:
                (output / f"{name}.png").write_bytes(adb("exec-out", "screencap", "-p"))
                missing = "、".join(label for label in labels if label not in controls)
                raise ValueError(f"{name} 没有显示{missing}，请检查截图和控件树。")

    def pinned(name, first, second):
        screen = capture(name, "新会话", first, second)
        if screen[first][1] >= screen[second][1] or "取消置顶" in screen:
            raise ValueError(f"{name} 预期「{first}」排在「{second}」之前，菜单保持关闭")
        return screen

    def press(start, end):
        # Android's draganddrop waits for the system long-press timeout before moving.
        adb("shell", "input", "draganddrop", *start, *end, 760)

    try:
        adb("shell", "am", "start", "-W", "-S", "-n", component, "--es", "screen", "session-browser")
        rows = pinned("live-list", FIRST, SECOND)
        press(rows[FIRST], rows[FIRST])
        menu = capture("native-held", "取消置顶", "复制与共享")
        if RESTORE in menu:
            raise ValueError("长按松手意外写入了手动顺序")
        adb("shell", "input", "keyevent", "BACK")
        rows = pinned("native-dismiss", FIRST, SECOND)
        press(rows[SECOND], rows[FIRST])
        rows = pinned("native-drag", SECOND, FIRST)
        press(rows[SECOND], rows[SECOND])
        menu = capture("native-restore", RESTORE, "取消置顶")
        adb("shell", "input", "tap", *menu[RESTORE])
        rows = pinned("native-original", FIRST, SECOND)
        adb("shell", "input", "tap", *rows[FIRST])
        capture("native-open", FIRST, "返回")
    finally:
        adb("shell", "rm", "-f", remote)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="用中文调试画廊检查长按菜单、组内拖动、恢复自动排序和点按打开。")
    parser.add_argument("--serial", required=True, help="独立测试模拟器的 ADB 序列号")
    parser.add_argument("output", type=Path, help="保存截图及其控件树的目录")
    options = parser.parse_args()
    try:
        check(options.serial, options.output)
    except (subprocess.SubprocessError, ValueError) as error:
        parser.error(str(error))
    print("置顶会话长按、拖动、恢复和点按均通过。")
