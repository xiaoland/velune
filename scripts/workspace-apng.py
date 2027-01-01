"""Assemble reviewed window captures, preserving aspect ratio and a static first frame."""

import argparse
from pathlib import Path

from PIL import Image, ImageOps


def encode(output, sources):
    frames = []
    for path in sources:
        with Image.open(path) as image:
            image = image.convert("RGB")
            if all(low == high for low, high in image.getextrema()):
                raise ValueError(f"Blank screenshot: {path}")
            frames.append(image)
    width = min(2000, *(im.width for im in frames))
    height = max(round(im.height * width / im.width) for im in frames)
    frames = [ImageOps.pad(im, (width, height), Image.Resampling.LANCZOS, color="#e3e6ef") for im in frames]
    frames[0].save(output, format="PNG", save_all=True, append_images=frames[1:], duration=3200, loop=0)
    with Image.open(output) as result:
        if result.n_frames != len(frames):
            raise ValueError("Missing or repeated screenshot")
        for index, frame in enumerate(frames):
            result.seek(index)
            if result.convert("RGB").tobytes() != frame.tobytes():
                raise ValueError(f"Frame {index} changed after encoding")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("frames", nargs="+", type=Path)
    args = parser.parse_args()
    if len(args.frames) < 2:
        parser.error("Provide at least two screenshots")
    encode(args.output, args.frames)
