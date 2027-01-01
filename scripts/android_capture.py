"""Read native-resolution Android screenshots and UI Automator screen coordinates."""

import re
import struct
import subprocess


def bounds(node):
    match = re.fullmatch(r"\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]", node.get("bounds", ""))
    if not match:
        raise ValueError("控件缺少屏幕坐标")
    return tuple(map(int, match.groups()))


def screenshot(path):
    with path.open("rb") as stream:
        header = stream.read(24)
    if not header.startswith(b"\x89PNG\r\n\x1a\n") or len(header) != 24:
        raise ValueError("请提供未缩放的 PNG 截图")
    width, height = struct.unpack(">II", header[16:24])
    rgb = subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", str(path), "-frames:v", "1",
        "-pix_fmt", "rgb24", "-f", "rawvideo", "-threads", "1", "pipe:1",
    ])
    return width, height, rgb
