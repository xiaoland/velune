#!/usr/bin/env python3
"""Compare UI Automator captures from one Gallery flow with the same keyboard open."""

import argparse
from pathlib import Path
from xml.etree import ElementTree

from android_capture import bounds


def only(nodes, label):
    matches = list(nodes)
    if len(matches) != 1:
        raise ValueError(f"需要 1 个{label}，找到 {len(matches)} 个")
    return matches[0]


def read(file, target, ime_top):
    root = ElementTree.parse(file)
    nodes = [n for n in root.iter("node") if n.get("package") == "app.velune.android"]
    if not nodes:
        raise ValueError("未找到 Velune 窗口")
    left, top, right, bottom = bounds(nodes[0])
    if not top < ime_top < bottom:
        raise ValueError(f"键盘上沿 {ime_top} 在窗口之外")

    query = None
    if target == "search":
        node = only((n for n in nodes if n.get("focused") == "true" and
                     n.get("class") == "android.widget.EditText"), "聚焦的搜索框")
        query = node.get("text")
    else:
        title = {"instruction": "保存并同步", "rule": "保存"}[target]
        node = only((n for n in nodes if n.get("text") == title), f"「{title}」")
        # Compose exposes the text and the actual click target separately.
        parents = {child: parent for parent in nodes for child in parent}
        while node.get("clickable") != "true":
            if node not in parents:
                raise ValueError(f"未找到「{title}」的点击区域")
            node = parents[node]
    box = bounds(node)
    x1, y1, x2, y2 = box
    if not (left <= x1 < x2 <= right and top <= y1 < y2 <= ime_top):
        raise ValueError(f"控件 {box} 超出窗口或被键盘遮挡，键盘上沿 {ime_top}")
    return box, query


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=("search", "instruction", "rule"))
    parser.add_argument("--ime-top", type=int, required=True, help="停靠键盘上沿的屏幕像素坐标")
    parser.add_argument("captures", nargs="+", type=Path)
    args = parser.parse_args()
    if len(args.captures) < 2:
        parser.error("请提供同一窗口、键盘和字号下的至少两个状态")
    first = None
    queries = set()
    for file in args.captures:
        try:
            box, query = read(file, args.target, args.ime_top)
        except (ValueError, OSError, ElementTree.ParseError) as error:
            parser.error(f"{file.name}，{error}")
        if first is None:
            first = box
        elif any(abs(a - b) > 1 for a, b in zip(first, box)):
            parser.error(f"{file.name}，控件从 {first} 移至 {box}，纵向移动 {box[1] - first[1]} px")
        queries.add(query)
    if args.target == "search" and len(queries) < 2:
        parser.error("缺少不同搜索词的对照")
    print(f"{len(args.captures)} 个状态，控件保持在 {first}，键盘上沿 {args.ime_top}")


if __name__ == "__main__":
    main()
