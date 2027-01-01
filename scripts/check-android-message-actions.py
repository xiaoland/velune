#!/usr/bin/env python3
"""Verify rendered message actions in a Chinese turn-details Gallery capture."""

import argparse
import subprocess
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from xml.etree import ElementTree

from android_capture import bounds, screenshot


@dataclass(frozen=True)
class Box:
    left: int
    top: int
    right: int
    bottom: int

    @property
    def x(self):
        return (self.left + self.right) / 2

    @property
    def y(self):
        return (self.top + self.bottom) / 2

    @property
    def size(self):
        return self.right - self.left, self.bottom - self.top


USER = ("编辑消息", "复制消息")
TURN = ("复制", "分叉会话", "本轮执行详情")
PITCH_DP = {"compact": 28, "standard": 29.4, "spacious": 32}


def actions(xml):
    root = ElementTree.parse(xml)
    parents = {child: node for node in root.iter() for child in node}
    rows = {}
    for node in root.iter("node"):
        label = node.get("content-desc")
        if label not in USER + TURN or node.get("package") != "app.velune.android":
            continue
        button = node
        while button is not None and button.get("clickable") != "true":
            button = parents.get(button)
        if button is None or button.get("enabled") != "true":
            raise ValueError(f"「{label}」不可点按")
        # Use the visible icon's center. The expanded touch target may extend into a sibling.
        box = Box(*bounds(node))
        if label not in rows or box.y > rows[label].y:
            rows[label] = box
    missing = [label for label in USER + TURN if label not in rows]
    if missing:
        raise ValueError(f"画面中缺少{'、'.join(missing)}，请停在 turn-details 最后一轮")
    return rows


def ink(image, label, center, scale):
    width, height, rgb = image
    # The tightest pair is 28 dp apart. Stay inside one cell at every density.
    radius = round(14 * scale)
    x, y = round(center.x), round(center.y)
    if x < radius or y < radius or x + radius > width or y + radius > height:
        raise ValueError(f"「{label}」超出截图范围")
    pixels = {}
    for j in range(y - radius, y + radius):
        for i in range(x - radius, x + radius):
            offset = (j * width + i) * 3
            pixels[i, j] = rgb[offset:offset + 3]
    background = Counter(pixels.values()).most_common(1)[0][0]
    points = [(i, j) for (i, j), color in pixels.items()
              if max(abs(a - b) for a, b in zip(color, background)) >= 32]
    if not points:
        raise ValueError(f"「{label}」在无障碍树中存在，但截图没有可见图形")
    xs, ys = zip(*points)
    return Box(min(xs), min(ys), max(xs) + 1, max(ys) + 1)


def check(path, scale, spacing):
    centers = actions(path.with_suffix(".xml"))
    image = screenshot(path)
    icons = {label: ink(image, label, box, scale) for label, box in centers.items()}
    errors = []
    pitches = []
    expected = PITCH_DP[spacing]
    for row in (USER, TURN):
        for left, right in zip(row, row[1:]):
            a, b = icons[left], icons[right]
            distance = (b.x - a.x) / scale
            pitches.append(distance)
            if abs(distance - expected) > 1:
                errors.append(f"{left}与{right}中心距 {distance:.1f} dp，预期约 {expected} dp")
            if abs(a.y - b.y) > scale:
                errors.append(f"{left}与{right}垂直偏差 {abs(a.y - b.y) / scale:.1f} dp")
    reference = icons["复制"].size
    copy = icons["复制消息"].size
    edit = icons["编辑消息"].size
    # Compose may clip neighboring accessibility bounds horizontally. The glyphs share a height.
    heights = {label: box.size[1] for label, box in centers.items()}
    if max(heights.values()) - min(heights.values()) > 1:
        errors.append(f"两排图标的高度不同（px）{heights}")
    if max(abs(a - b) for a, b in zip(copy, reference)) > 1:
        errors.append(f"用户复制 {copy} px，回合末复制 {reference} px，允许 1 px 栅格化误差")
    # The square pencil is slightly narrower than the stacked pages, even at the same size.
    if abs(edit[0] - reference[0]) > reference[0] * 0.10 or abs(edit[0] - edit[1]) > 1:
        errors.append(f"编辑 {edit} px 与回合末复制 {reference} px 的可见图形大小不协调")
    if errors:
        raise ValueError("，".join(errors))
    print(f"{path.name}  中心距 {' / '.join(f'{d:.1f}' for d in pitches)} dp，"
          f"编辑 {edit} px，用户复制 {copy} px，回合末复制 {reference} px")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path, help="turn-details 的 PNG 截图，旁边放同名 UI Automator XML")
    parser.add_argument("--density", required=True, type=int, help="设备当前生效的 wm density（dpi）")
    parser.add_argument("--spacing", choices=PITCH_DP, default="standard", help="Velune 显示密度，默认 standard")
    args = parser.parse_args()
    if args.density <= 0:
        parser.error("屏幕密度应大于零")
    try:
        check(args.capture, args.density / 160, args.spacing)
    except (ValueError, OSError, ElementTree.ParseError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
