#!/usr/bin/env python3
from __future__ import annotations

import argparse
import os
import shutil
import stat
import sys
from pathlib import Path

import bindgen_cache
import macos_native_cache
from build_lock import FileLock

DOMAINS = {
    "cross-rust": Path("build-output/cross-rust"),
    "build-tools": Path("build-output/build-tools"),
}

PLATFORMS = ("macos", "ios", "android", "windows")


class UnsafeCache(RuntimeError):
    pass


def is_link(path: Path) -> bool:
    junction = getattr(path, "is_junction", None)
    return path.is_symlink() or (junction is not None and junction())


def contained_path(repo: Path, relative: Path) -> Path:
    if relative.is_absolute() or ".." in relative.parts:
        raise UnsafeCache(f"不接受仓库外路径：{relative}")
    path = repo / relative
    if is_link(path):
        raise UnsafeCache(f"目标是符号链接或 junction：{relative}")
    if path.exists() and path.resolve() != (repo / relative):
        raise UnsafeCache(f"目标解析到了仓库外：{relative}")
    return path


def usage(path: Path) -> tuple[int, int, int]:
    if not path.exists():
        return 0, 0, 0
    if is_link(path):
        return 0, 0, 1
    total = files = links = 0
    hardlinks = set()
    stack = [path]
    while stack:
        current = stack.pop()
        with os.scandir(current) as entries:
            for entry in entries:
                info = entry.stat(follow_symlinks=False)
                if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
                    links += 1
                elif stat.S_ISDIR(info.st_mode):
                    stack.append(Path(entry.path))
                elif stat.S_ISREG(info.st_mode):
                    files += 1
                    identity = (info.st_dev, info.st_ino)
                    if info.st_nlink > 1:
                        if identity in hardlinks:
                            continue
                        hardlinks.add(identity)
                    total += info.st_blocks * 512 if hasattr(info, "st_blocks") else info.st_size
    return total, files, links


def gib(value: int) -> str:
    return f"{value / (1024 ** 3):.2f} GiB"


def report(repo: Path) -> None:
    print("Velune 可再生构建缓存（allocated bytes；不含外部链接目标）")
    host = repo / "target"
    if is_link(host):
        print("  host-rust: target 是链接；由目录所有者报告和回收（mbx: mbx cache stats）")
    else:
        size, files, links = usage(host)
        print(f"  host-rust (Cargo target): {gib(size)}, {files} files, {links} links")
    for name, relative in DOMAINS.items():
        path = contained_path(repo, relative)
        size, files, links = usage(path)
        print(f"  domain {name}: {gib(size)}, {files} files, {links} links")
    shared = macos_native_cache.cache_root(dict(os.environ))
    if shared is not None:
        native = macos_native_cache.report(shared)
        valid = sum(1 for entry in native["entries"] if entry["valid"])
        invalid = len(native["entries"]) - valid
        budget = macos_native_cache.budget_bytes(dict(os.environ))
        print(f"  domain macos-native: {gib(native['bytes'])} / 预算 {gib(budget)}, "
              f"{valid} valid entries, {invalid} invalid, {native['files']} files at {native['path']}")
    bindgen_root = bindgen_cache.cache_root(dict(os.environ))
    if bindgen_root is not None:
        entries = bindgen_root / "entries"
        size, files, links = usage(entries)
        count = len([path for path in entries.iterdir() if path.is_dir()]) if entries.is_dir() else 0
        print(f"  domain bindgen: {gib(size)} / 预算 {gib(bindgen_cache.budget_bytes(dict(os.environ)))}, "
              f"{count} entries, {files} files, {links} links at {entries}")
    known = {relative.name for relative in DOMAINS.values()}
    output = contained_path(repo, Path("build-output"))
    others = []
    if output.is_dir():
        with os.scandir(output) as entries:
            others = [Path(entry.path) for entry in entries
                      if entry.is_dir(follow_symlinks=False) and entry.name not in known]
    if others:
        size = sum(usage(path)[0] for path in others)
        print(f"用途域以外：{len(others)} 个目录共 {gib(size)}（生成目录、App 与任务输出；本工具不回收）")


def cargo_lock(path: Path):
    locks = []
    paths = [path / ".cargo-lock"]
    try:
        with os.scandir(path) as entries:
            first_level = [
                Path(entry.path)
                for entry in entries
                if entry.is_dir(follow_symlinks=False) and not entry.is_symlink()
            ]
        for directory in first_level:
            paths.append(directory / ".cargo-lock")
            if directory.name not in {"debug", "release", "check"}:
                paths.extend(directory / profile / ".cargo-lock" for profile in ("debug", "release", "check"))

        for lock_path in sorted(set(paths)):
            if not lock_path.exists():
                continue
            if is_link(lock_path):
                raise UnsafeCache(f"Cargo 锁文件是符号链接：{lock_path}")
            lock = FileLock(lock_path, blocking=False)
            try:
                lock.__enter__()
            except (BlockingIOError, OSError):
                raise UnsafeCache(f"Cargo 正在使用 {lock_path}") from None
            locks.append(lock)
        return locks
    except BaseException:
        for lock in reversed(locks):
            lock.__exit__(None, None, None)
        raise


def prune(repo: Path, name: str, budget: int, apply: bool) -> None:
    relative = DOMAINS[name]
    path = contained_path(repo, relative)
    if not path.exists():
        print(f"{relative} 不存在，无需回收")
        return
    if not apply:
        size, files, links = usage(path)
        print(f"{relative}: {gib(size)}, {files} files, {links} links；预算 {gib(budget)}")
        if size <= budget:
            print("未超过预算，不回收")
            return
        if links:
            raise UnsafeCache(f"缓存域内含 {links} 个符号链接或 junction，拒绝整体回收")
        print(f"预览：apply 将整体移除 {relative}；下次相应平台构建会重新生成该缓存")
        return

    output = contained_path(repo, Path("build-output"))
    acquired = []
    try:
        builds = (*PLATFORMS, "bindgen") if name == "build-tools" else PLATFORMS
        for build in builds:
            lock = FileLock(output / "build-state" / "locks" / f"{build}.lock", blocking=False)
            try:
                lock.__enter__()
            except (BlockingIOError, OSError):
                raise UnsafeCache(f"平台构建仍在运行：{build}") from None
            acquired.append(lock)
        acquired.extend(cargo_lock(path))
        if contained_path(repo, relative) != path or is_link(path):
            raise UnsafeCache("锁定后缓存路径身份改变")
        current, files, links = usage(path)
        print(f"{relative}: {gib(current)}, {files} files, {links} links；预算 {gib(budget)}")
        if links:
            raise UnsafeCache(f"缓存域内含 {links} 个符号链接或 junction")
        if current <= budget:
            print("获取锁后缓存已低于预算，不回收")
            return
        shutil.rmtree(path)
        print(f"已回收 {relative}（{gib(current)}）；这是再生缓存，下次相应构建会重新生成")
    finally:
        for lock in reversed(acquired):
            lock.__exit__(None, None, None)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Report and explicitly prune only Velune's bounded, regenerable build caches.")
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[1])
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("report", help="报告各用途域的构建缓存")
    clean = sub.add_parser("prune", help="按缓存域预算预览或回收")
    clean.add_argument("--domain", choices=DOMAINS, required=True)
    clean.add_argument("--budget-gib", type=float, required=True, help="缓存保留预算；超过后整体回收该域")
    clean.add_argument("--apply", action="store_true", help="执行预览中的回收")
    args = parser.parse_args(argv)
    try:
        repo = args.repo.resolve(strict=True)
        if args.action == "report":
            report(repo)
            return 0
        if not (0 <= args.budget_gib <= 1_048_576):
            raise UnsafeCache("预算须为 0 到 1,048,576 GiB")
        prune(repo, args.domain, int(args.budget_gib * 1024 ** 3), args.apply)
        if not args.apply:
            print("预览结束，磁盘内容未修改")
        return 0
    except (OSError, UnsafeCache) as error:
        print(f"无法安全处理构建缓存：{error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
