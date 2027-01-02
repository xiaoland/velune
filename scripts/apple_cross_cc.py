#!/usr/bin/env python3
"""Target C compiler for SDK-free Apple cross builds on Linux."""
import os
import sys
from pathlib import Path


def arguments(args):
    result = []
    iterator = iter(args)
    for arg in iterator:
        if arg in ("-target", "--target", "-isysroot", "--sysroot", "-arch"):
            next(iterator)
        elif not arg.startswith(("--target=", "-target=", "-isysroot", "--sysroot=", "-mmacosx-version-min=",
                                 "-miphoneos-version-min=", "-mios-simulator-version-min=", "-mios-version-min=")):
            result.append(arg)
    return result


def main():
    zig = os.environ["VELUNE_APPLE_ZIG"]
    tool = Path(sys.argv[0]).name
    if tool in ("zigar", "zigranlib"):
        os.execv(zig, [zig, tool[3:], *sys.argv[1:]])
    target = os.environ["VELUNE_APPLE_ZIG_TARGET"]
    args = arguments(sys.argv[1:])
    if "-c" in args and "-" in args and "-o" not in args:
        # Go's compiler feature probe otherwise creates -.o in the source mirror.
        args += ["-o", os.devnull]
    include = Path(zig).parent / "lib/libc/include/any-macos-any"
    headers = ["-isystem", str(include)] if "-ios." in target else []
    os.execv(zig, [zig, "cc", "-target", target, "-fno-sanitize-trap=undefined", *headers, *args])


if __name__ == "__main__":
    main()
