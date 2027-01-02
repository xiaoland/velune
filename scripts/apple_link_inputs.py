#!/usr/bin/env python3
"""Capture rustc's Apple linker invocation on Linux and replay it with the Mac SDK.

Only compiler-produced files become link inputs; the empty SDK stays on Linux.
Stable file names allow rsync to reuse unchanged objects across builds.
"""
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

INPUT = "@VELUNE_INPUT@/"
OUTPUT = "@VELUNE_OUTPUT@"
SDK = "@VELUNE_SDK@"


def expand_response(args):
    for arg in args:
        if arg.startswith("@") and not arg.startswith(("@rpath/", "@loader_path/", "@executable_path/")):
            yield from expand_response(shlex.split(Path(arg[1:]).read_text()))
        else:
            yield arg


def save_file(path, directory, roots):
    path = path.resolve(strict=True)
    if not path.is_file():
        raise ValueError(f"链接输入不是普通文件：{path}")
    for label, root in roots:
        try:
            relative = path.relative_to(root)
        except ValueError:
            continue
        name = Path(label) / (relative.name if label.startswith("temporary-") else relative)
        break
    else:
        raise ValueError(f"链接输入不在编译器目录内：{path}")
    target = directory / name
    target.parent.mkdir(parents=True, exist_ok=True)
    # Use atomic hardlinks for stable compiler outputs; copy rare cross-filesystem inputs.
    temporary = target.with_name(f"{target.name}.{os.getpid()}.new")
    temporary.unlink(missing_ok=True)
    try:
        os.link(path, temporary)
    except OSError:
        shutil.copyfile(path, temporary)
    os.replace(temporary, target)
    return INPUT + name.as_posix()


def capture(args, directory, roots, empty_sdk):
    args = list(expand_response(args))
    output = Path(args[args.index("-o") + 1])
    kind = "bindings" if output.name.startswith("libvelune_bindings") else "helper"
    if kind == "helper" and output.name != "velune" and not output.name.startswith("velune-"):
        raise ValueError(f"未预期的 Apple 链接产物：{output}")
    # rustc's temporary directory is named randomly; give its inputs a stable name per product.
    stable_roots = [(f"temporary-{kind}", root) if label == "temporary" else (label, root)
                    for label, root in roots]
    saved = set()

    def relocate(path):
        value = save_file(Path(path), directory, stable_roots)
        saved.add(value[len(INPUT):])
        return value

    search = [Path(arg[2:]) for arg in args if arg.startswith("-L") and len(arg) > 2]
    search += [Path(args[index + 1]) for index, arg in enumerate(args[:-1]) if arg == "-L"]
    # System libs are resolved by clang using the real SDK. Explicit native library inputs
    # may be referenced by -l rather than an absolute archive path.
    for index, arg in enumerate(args):
        library = args[index + 1] if arg == "-l" else arg[2:] if arg.startswith("-l") else None
        if library:
            for path in search:
                for name in (f"lib{library}.a", f"lib{library}.dylib"):
                    if (path / name).is_file():
                        relocate(path / name)
    result = []
    iterator = iter(args)
    for arg in iterator:
        if arg == "-o":
            next(iterator)
            result += [arg, OUTPUT]
        elif arg in ("-isysroot", "--sysroot"):
            if Path(next(iterator)).resolve() != empty_sdk:
                raise ValueError("未预期的交叉 SDK")
            result += [arg, SDK]
        elif arg.startswith("--sysroot="):
            if Path(arg.split("=", 1)[1]).resolve() != empty_sdk:
                raise ValueError("未预期的交叉 SDK")
            result.append("--sysroot=" + SDK)
        elif arg == "-L" or (arg.startswith("-L") and len(arg) > 2):
            path = Path(next(iterator) if arg == "-L" else arg[2:]).resolve()
            for label, root in stable_roots:
                try:
                    relative = path.relative_to(root)
                except ValueError:
                    continue
                result += ["-L", INPUT + (Path(label) / relative).as_posix()]
                break
        elif arg.startswith("-Wl,"):
            parts = arg.split(",")
            result.append(",".join(SDK if part == str(empty_sdk) else relocate(part) if part.startswith("/") else part
                                   for part in parts))
        elif arg.startswith("/"):
            result.append(relocate(arg))
        else:
            result.append(arg)
    manifest = directory / f"{kind}.json"
    temporary_manifest = manifest.with_suffix(".new")
    temporary_manifest.write_text(json.dumps({"arguments": result, "files": sorted(saved)}, indent=2))
    os.replace(temporary_manifest, manifest)
    # Cargo expects an output to track freshness. It is deliberately isolated in the
    # Linux cross target and never copied back as an executable.
    output.write_bytes(b"Velune deferred Apple linker output\n")
    output.chmod(0o755)


def replay(directory, kind, output, sdk):
    data = json.loads((directory / f"{kind}.json").read_text())
    for name in data["files"]:
        path = directory / name
        if not path.is_relative_to(directory) or not path.is_file() or path.resolve() != path:
            raise ValueError(f"缺少链接输入：{path}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        product = Path(temporary) / output.name
        args = [arg.replace(INPUT, str(directory) + "/").replace(OUTPUT, str(product)).replace(SDK, str(sdk))
                for arg in data["arguments"]]
        subprocess.run(["xcrun", "--sdk", "macosx", "clang", "-isysroot", str(sdk),
                        "-mmacosx-version-min=15.0", *args], check=True)
        os.replace(product, output)


def main():
    directory = Path(os.environ["VELUNE_APPLE_LINK_INPUTS"])
    roots = [("target", Path(os.environ["CARGO_TARGET_DIR"])),
             ("toolchain", Path(os.environ["VELUNE_APPLE_RUST_SYSROOT"])),
             ("temporary", Path(os.environ["TMPDIR"]))]
    capture(sys.argv[1:], directory, roots, Path(os.environ["SDKROOT"]))


if __name__ == "__main__":
    main()
