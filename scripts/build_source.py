
import hashlib
import json
import os
import re
import subprocess
from pathlib import Path

LOCAL_ROOTS = {".personal", ".work", "tasks", "tmp", "svc.local.json"}
LOCAL_CONFIG_NAMES = {".svc.env.local", "AGENTS.local.md"}


def local_only_path(relative):
    return relative.partition("/")[0] in LOCAL_ROOTS or not LOCAL_CONFIG_NAMES.isdisjoint(relative.split("/"))


SOURCE_OUTPUT_PATHS = (
    ".git", "target", "target-legacy", "build-output", ".build", ".swiftpm", "DerivedData", "dist",
    "app/android/.gradle", "app/android/build", "app/android/.kotlin", "app/android/app/build",
    "app/android/bindings/build",
    "app/windows/bin", "app/windows/obj",
    "app/ios/xcuserdata", "app/ios/Velune.xcodeproj/xcuserdata",
    "app/ios/Velune.xcodeproj/project.xcworkspace/xcuserdata",
    "packages/agent-runtime/runtime-support/node_modules", "scripts/__pycache__",
)


def ignored_source_path(relative):
    return local_only_path(relative) or any(relative == path or relative.startswith(path + "/") for path in SOURCE_OUTPUT_PATHS)


def source_tree_entries(directory, prefix=""):
    with os.scandir(directory) as entries:
        for entry in entries:
            relative = prefix + entry.name
            if relative == "SOURCE-ARCHIVE.json" or ignored_source_path(relative):
                continue
            yield relative, entry
            if entry.is_dir(follow_symlinks=False):
                yield from source_tree_entries(entry.path, relative + "/")


def source_tree_digest(root: Path) -> str:
    value = hashlib.sha256()
    # The archive format orders full POSIX paths, not siblings in each directory.
    for relative, entry in sorted(source_tree_entries(root)):
        value.update(relative.encode() + b"\0")
        if entry.is_symlink():
            value.update(b"L" + os.readlink(entry.path).encode())
        elif entry.is_file():
            value.update(b"F")
            with open(entry.path, "rb") as source:
                for block in iter(lambda: source.read(1024 * 1024), b""):
                    value.update(block)
        elif entry.is_dir():
            value.update(b"D")
    return value.hexdigest()


def digest(path):
    value = hashlib.sha256()
    with Path(path).open("rb") as source:
        for part in iter(lambda: source.read(1024 * 1024), b""):
            value.update(part)
    return value.hexdigest()


def is_git_checkout(root):
    result = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"], cwd=root,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
    )
    return result.returncode == 0 and Path(result.stdout.strip()).resolve() == root.resolve()


def source_provenance(root):
    if is_git_checkout(root):
        return {
            "source_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
            "dirty": bool(subprocess.check_output(["git", "status", "--porcelain"], cwd=root, text=True)),
            "source_tag": None,
        }
    try:
        metadata = json.loads((root / "SOURCE-ARCHIVE.json").read_text())
        commit = metadata["source_commit"]
        expected_tree = metadata["source_tree_sha256"]
    except (OSError, KeyError, TypeError, json.JSONDecodeError) as error:
        raise ValueError("source provenance requires a Git checkout or a complete SOURCE-ARCHIVE.json") from error
    if not isinstance(commit, str) or not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("SOURCE-ARCHIVE.json contains an invalid source_commit")
    if not isinstance(expected_tree, str) or not re.fullmatch(r"[0-9a-f]{64}", expected_tree):
        raise ValueError("SOURCE-ARCHIVE.json contains an invalid source_tree_sha256")
    dirty = metadata.get("dirty", False)
    if not isinstance(dirty, bool):
        raise ValueError("SOURCE-ARCHIVE.json contains an invalid dirty flag")
    return {"source_commit": commit, "dirty": source_tree_digest(root) != expected_tree or dirty,
            "source_tag": metadata.get("source_tag")}


def snapshot_identity(snapshot):
    return hashlib.sha256(json.dumps(snapshot, sort_keys=True).encode()).hexdigest()
