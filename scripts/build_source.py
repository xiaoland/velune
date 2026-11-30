"""Source archive identity shared by release and rebuild tools."""

import hashlib
import os
from pathlib import Path


SOURCE_OUTPUT_PATHS = (
    ".git", "target", ".build", ".swiftpm", "DerivedData", "dist",
    "app/android/.gradle", "app/android/build", "app/android/.kotlin", "app/android/app/build",
    "app/windows/bin", "app/windows/obj",
    "app/ios/xcuserdata", "app/ios/Velune.xcodeproj/xcuserdata",
    "app/ios/Velune.xcodeproj/project.xcworkspace/xcuserdata",
    "packages/agent-runtime/runtime-support/node_modules", "scripts/__pycache__",
)


def ignored_source_path(relative):
    return any(relative == path or relative.startswith(path + "/") for path in SOURCE_OUTPUT_PATHS)


def source_tree_digest(root: Path) -> str:
    value = hashlib.sha256()
    root = Path(root)
    paths = []
    for directory, folders, files in os.walk(root, topdown=True, followlinks=False):
        base = Path(directory)
        relative_base = base.relative_to(root).as_posix()
        prefix = "" if relative_base == "." else relative_base + "/"
        links = [name for name in folders if (base / name).is_symlink()]
        folders[:] = [name for name in folders if not ignored_source_path(prefix + name) and name not in links]
        paths.extend(base / name for name in links + folders + files)
    for path in sorted(paths, key=lambda item: item.relative_to(root).as_posix()):
        relative = path.relative_to(root).as_posix()
        if relative == "SOURCE-ARCHIVE.json" or ignored_source_path(relative):
            continue
        value.update(relative.encode() + b"\0")
        if path.is_symlink():
            value.update(b"L" + os.readlink(path).encode())
        elif path.is_file():
            value.update(b"F")
            with path.open("rb") as source:
                for block in iter(lambda: source.read(1024 * 1024), b""):
                    value.update(block)
        elif path.is_dir():
            value.update(b"D")
    return value.hexdigest()
