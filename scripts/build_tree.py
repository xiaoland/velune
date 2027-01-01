"""Standalone safety checks for compiler-owned trees (also sent to Linux workers)."""
import hashlib
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

CARGO_DIRS = ("incremental", "deps", "build", ".fingerprint", "examples", ".mbx-build-script-shims")
CARGO_LOCKS = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")
PROTECTED_DIRS = {".git", ".velune", "sessions", "checks", "evidence", "acceptance",
                  "build-state", "verification", "development", "runtime-support", "instances"}


def cargo_cache_paths(base, names, *, products=False):
    if base.resolve() != base or not base.is_dir():
        return
    targets = [base] + [path for path in base.iterdir() if path.is_dir() and not path.is_symlink()
                        and re.fullmatch(r"[\w]+(?:-[\w]+){2,}", path.name)]
    for target in targets:
        for profile in ("debug", "release", "check"):
            for name in names:
                path = target / profile / name
                if path.is_dir() or path.is_symlink():
                    yield path
            if products and (target / profile).is_dir() and not (target / profile).is_symlink():
                yield from (path for path in (target / profile).iterdir()
                            if path.name.startswith("libvelune_bindings.") or path.name in
                            {"velune-bindgen", "velune-bindgen.exe"})


@dataclass
class Inspection:
    size: int
    modified: float
    identity: str
    reason: str = ""


def inspect_tree(path, *, identify=True, kind="cache", git=True):
    size = 0
    modified = 0
    fingerprint = hashlib.sha256()
    reason = ""
    try:
        if path.resolve() != path or not (path.is_dir() or kind == "cold" and path.is_file()):
            return Inspection(0, 0, "", "路径包含链接或不是普通产物")
        root_info = path.lstat()
        pending = [path]
        while pending:
            current = pending.pop()
            info = current.lstat()
            relative = current.relative_to(path)
            if identify:
                fingerprint.update(repr((str(relative), info.st_dev, info.st_ino, info.st_mode,
                                         info.st_size, info.st_mtime_ns,
                                         info.st_ctime_ns if current != path else 0)).encode())
            modified = max(modified, info.st_mtime)
            if info.st_dev != root_info.st_dev or info.st_uid != os.getuid():
                reason = "跨卷或非当前用户所有"
                continue
            if kind == "cold" and current.name == ".git":
                if not stat.S_ISDIR(info.st_mode):
                    reason = f"依赖检出链接到独立 Git 数据 {relative}"
                    continue
                if git:
                    checked = subprocess.run(["git", "-C", str(current.parent), "status", "--porcelain",
                                              "--untracked-files=normal"], capture_output=True,
                                             env={**os.environ, "GIT_OPTIONAL_LOCKS": "0"})
                    if checked.returncode or checked.stdout:
                        reason = f"依赖检出有未提交内容或无法核实 {relative}"
                        continue
            if stat.S_ISDIR(info.st_mode):
                if current != path and kind != "mirror" and (
                    current.name in PROTECTED_DIRS and not (kind == "cold" and current.name == ".git")
                    or current.suffix == ".app" and kind != "cold"
                ):
                    reason = f"混有受保护目录 {relative}"
                    continue
                pending.extend(sorted(current.iterdir(), reverse=True))
            elif stat.S_ISREG(info.st_mode):
                # git status itself reads checkout metadata; those reads do not signify a build.
                if kind != "cold" or ".git" not in relative.parts:
                    modified = max(modified, info.st_atime)
                if identify and current == path:
                    with os.fdopen(os.open(current, os.O_RDONLY | os.O_NOFOLLOW), "rb") as contents:
                        for block in iter(lambda: contents.read(1024 * 1024), b""):
                            fingerprint.update(block)
                if info.st_nlink == 1:
                    size += info.st_blocks * 512
            elif kind == "cache" or not stat.S_ISLNK(info.st_mode):
                reason = f"符号链接或特殊文件 {relative}"
    except (OSError, RuntimeError) as error:
        reason = f"扫描不完整：{error}"
    return Inspection(size, modified, fingerprint.hexdigest(), reason)


def remove_unchanged_tree(path, unchanged):
    """Detach a verified cache under producer locks and validate before removing."""
    path = Path(path)
    if path.resolve() != path or not (path.is_dir() or path.is_file()) or not unchanged(path):
        raise RuntimeError(f"回收前目录已经改变：{path}")
    if not shutil.rmtree.avoids_symlink_attacks:
        raise RuntimeError("当前平台不支持安全目录回收")
    # Renaming on the same volume leaves the verified inode in a private
    # directory. A replacement at the old path is never deleted.
    directory = Path(tempfile.mkdtemp(prefix=".velune-reclaim-", dir=path.parent))
    detached = directory / path.name
    try:
        path.rename(detached)
        if not unchanged(detached):
            raise RuntimeError(f"移入隔离目录后发现内容变化：{path}")
        if detached.is_dir():
            shutil.rmtree(detached)
        else:
            detached.unlink()
    except BaseException:
        if detached.exists():
            try:
                if not path.exists() and not path.is_symlink():
                    detached.rename(path)
            finally:
                if detached.exists():
                    print(f"保留已移动的目录：{detached}", file=sys.stderr)
        raise
    finally:
        # Never recursively clean quarantine on error.
        if not any(directory.iterdir()):
            directory.rmdir()


def remove_tree(path, identity, *, kind="cache"):
    def unchanged(candidate):
        # SwiftPM checkouts borrow objects from an absolute sibling path, so git cannot
        # read them in quarantine. The same identity proves the clean tree did not change.
        info = inspect_tree(candidate, kind=kind, git=candidate == Path(path))
        return not info.reason and info.identity == identity

    remove_unchanged_tree(path, unchanged)
