#!/usr/bin/env python3

import os
import shutil
import sys
import tempfile
from pathlib import Path

from build_lock import FileLock
from build_source import digest

CACHE_VERSION = "lint-cache-version.txt"
PUBLIC_METADATA = (
    CACHE_VERSION,
    "maven.google/master-index.xml",
    "maven.google/**/group-index.xml",
    "maven-versions/repo1.maven.org/**/maven-metadata.xml",
    "maven-versions/repo.gradle.org/**/maven-metadata.xml",
    "sdk_index/snapshot.gz",
)


def copy_newer_metadata(source, destination):
    source = source.resolve()
    destination = destination.resolve()
    source_version = source / CACHE_VERSION
    target_version = destination / CACHE_VERSION
    if not source_version.is_file() or source_version.is_symlink():
        return
    if target_version.is_file() and source_version.read_bytes() != target_version.read_bytes():
        return
    for pattern in PUBLIC_METADATA:
        for entry in source.glob(pattern):
            if entry.is_symlink() or not entry.is_file() or not entry.resolve().is_relative_to(source):
                continue
            target = destination / entry.relative_to(source)
            if not target.resolve().is_relative_to(destination):
                continue
            if target.is_file() and target.stat().st_mtime_ns >= entry.stat().st_mtime_ns:
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=target.parent) as temporary:
                staged = Path(temporary) / target.name
                shutil.copy2(entry, staged)
                staged.replace(target)


def sync_metadata(project, cache, mode):
    shared = cache / digest(project / "build.gradle.kts")
    with FileLock(shared / "metadata.lock"):
        for module in ("app", "bindings"):
            local = project / module / "build/intermediates/lint-cache/lintAnalyzeDebug"
            if mode == "seed":
                copy_newer_metadata(shared, local)
            else:
                copy_newer_metadata(local, shared)


if __name__ == "__main__":
    gradle_home = Path(os.environ.get("GRADLE_USER_HOME") or Path.home() / ".gradle")
    project = Path(__file__).resolve().parent.parent / "app/android"
    try:
        sync_metadata(project, gradle_home / "caches/velune-lint-metadata", sys.argv[1])
    except OSError as error:
        print(f"Android lint 元数据缓存暂不可用：{error}", file=sys.stderr)
