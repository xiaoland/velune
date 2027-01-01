#!/usr/bin/env python3
"""Exercise send modes through the debug gallery on an isolated emulator."""

import argparse
import os
import subprocess
import time
from pathlib import Path
from xml.etree import ElementTree

from android_capture import bounds

PACKAGE = "app.velune.android"
QUEUE = "排队，本轮结束后发送"
INSERT = "插入本轮"
INSERT_HELP = "插入正在运行的本轮，沿用本轮的模型和推理强度"


def check(serial, output):
    def adb(*args):
        return subprocess.check_output(["adb", "-s", serial, *map(str, args)], timeout=60)

    if adb("shell", "getprop", "ro.kernel.qemu").strip() != b"1":
        raise ValueError("只允许在已经启动的隔离测试模拟器上检查")
    component = PACKAGE + "/.GalleryActivity"
    if b"GalleryActivity" not in adb("shell", "cmd", "package", "resolve-activity", "--brief", "-n", component):
        raise ValueError("模拟器上缺少带有 GalleryActivity 的调试版")
    output.mkdir(parents=True, exist_ok=True)
    remote = f"/data/local/tmp/steer-menu-{os.getpid()}.xml"

    def capture(name, ready):
        deadline = time.monotonic() + 28
        while True:
            result = adb("shell", "uiautomator", "dump", remote)
            if b"dumped" in result:
                data = adb("exec-out", "cat", remote)
                nodes = [node for node in ElementTree.fromstring(data).iter("node") if node.get("package") == PACKAGE]
                (output / f"{name}.xml").write_bytes(data)
                if ready(nodes):
                    (output / f"{name}.png").write_bytes(adb("exec-out", "screencap", "-p"))
                    return nodes
            if time.monotonic() >= deadline:
                (output / f"{name}.png").write_bytes(adb("exec-out", "screencap", "-p"))
                raise ValueError(f"{name} 未达到预期状态，请检查截图和控件树")

    def labeled(nodes, *labels):
        return next((node for node in nodes if node.get("text") in labels or node.get("content-desc") in labels), None)

    def editor(nodes):
        return next((node for node in nodes if node.get("class") == "android.widget.EditText"), None)

    def center(node):
        left, top, right, bottom = bounds(node)
        return (left + right) // 2, (top + bottom) // 2

    def open_draft(screen, draft):
        adb("shell", "am", "start", "-W", "-S", "-n", component, "--es", "screen", screen)
        initial = capture(f"{draft}-initial", lambda nodes: editor(nodes) is not None)
        adb("shell", "input", "tap", *center(editor(initial)))
        capture(f"{draft}-focused", lambda nodes: editor(nodes) is not None and
                editor(nodes).get("focused") == "true")
        adb("shell", "input", "text", draft)
        capture(f"{draft}-typing", lambda nodes: editor(nodes) is not None and
                editor(nodes).get("text") == draft)
        adb("shell", "input", "keyevent", "BACK")
        return capture(f"{draft}-draft", lambda nodes: editor(nodes) is not None and
                       editor(nodes).get("text") == draft and
                       labeled(nodes, QUEUE, "排队") is not None and
                       center(labeled(nodes, QUEUE, "排队")) != (0, 0))

    def assert_no_insert(nodes):
        if labeled(nodes, "介入", INSERT, INSERT_HELP) is not None:
            raise ValueError("输入区出现了独立的插入按钮或不可用的插入菜单项")

    def hold(node):
        point = center(node)
        adb("shell", "input", "swipe", *point, *point, 800)

    try:
        nodes = open_draft("running", "110011")
        assert_no_insert(nodes)
        adb("shell", "input", "tap", *center(labeled(nodes, QUEUE, "排队")))
        queued = capture("queued", lambda nodes: labeled(nodes, "排队中（2）") is not None and
                         editor(nodes) is not None and editor(nodes).get("text") != "110011")
        adb("shell", "input", "tap", *center(labeled(queued, "排队中（2）")))
        capture("queued-message", lambda nodes: labeled(nodes, "110011") is not None)

        nodes = open_draft("running", "220022")
        assert_no_insert(nodes)
        queue = labeled(nodes, QUEUE)
        if queue is None or not any(node.get("long-clickable") == "true" and
                                    bounds(node) == bounds(queue) for node in nodes):
            raise ValueError("排队按钮没有可由读屏触发的长按操作")
        hold(queue)
        menu = capture("send-menu", lambda nodes: labeled(nodes, INSERT, INSERT_HELP) is not None)
        if labeled(menu, QUEUE) is None:
            raise ValueError("发送方式菜单缺少排队")
        adb("shell", "input", "tap", *center(labeled(menu, INSERT, INSERT_HELP)))
        inserted = capture("inserted-cleared", lambda nodes: labeled(nodes, "排队中（1）") is not None and
                           editor(nodes) is not None and editor(nodes).get("text") != "220022")
        # The simulated approval occupies the transcript viewport; dismiss it to see the inserted entry.
        approval = labeled(inserted, "允许")
        if approval is not None:
            adb("shell", "input", "tap", *center(approval))
        capture("inserted", lambda nodes: labeled(nodes, "220022") is not None and
                editor(nodes) is not None and editor(nodes).get("text") != "220022")

        nodes = open_draft("running-no-steer", "330033")
        assert_no_insert(nodes)
        hold(labeled(nodes, QUEUE, "排队"))
        single = capture("queue-only-held", lambda nodes: editor(nodes) is not None)
        assert_no_insert(single)
        if labeled(single, "330033") is None:
            raise ValueError("只有排队可用时长按不应发送或清空草稿")
    finally:
        adb("shell", "rm", "-f", remote)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="在简体中文调试画廊检查发送的点按、长按与不可插入状态")
    parser.add_argument("--serial", required=True, help="独立测试模拟器的 ADB 序列号")
    parser.add_argument("output", type=Path, help="保存截图及控件树的目录")
    options = parser.parse_args()
    try:
        check(options.serial, options.output)
    except (subprocess.SubprocessError, ValueError) as error:
        parser.error(str(error))
    print("点按排队、长按插入、不可插入及无独立插入按钮均通过。")
