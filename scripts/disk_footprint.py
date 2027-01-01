"""Inventory of Velune development data on the Mac data volume."""

from __future__ import annotations

import json
import math
import os
import re
import shutil
import stat
import subprocess
import tempfile
import time
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path

from macos_identity import DEVELOPMENT_TEMP, MARKER, SCHEMA, inside

DATA_VOLUME = Path("/System/Volumes/Data")
VAR_TMP = Path("/private/var/tmp")
GIB = 1 << 30
TEST_PREFIXES = ("velune-runtime-contract-", "velune-detached-shutdown-", "velune-acp-control-peer-")
CATEGORIES = {
    "development_homes": "开发 home",
    "var_tmp": "/private/var/tmp 临时目录",
    "macos_runtime_tmp": "/private/tmp Mac 签名运行副本与辅助程序",
    "macos_composer_tmp": "/private/tmp Mac Composer 验收副本",
    "test_tmp": "$TMPDIR 测试遗留（已知前缀）",
    "core_simulator": "CoreSimulator 总目录（无法可靠识别 Velune 设备）",
}


@dataclass
class Entry:
    path: Path
    info: os.stat_result
    bytes: int
    modified: float
    accessed: float
    complete: bool


def positive_number(value):
    number = float(value)
    if not math.isfinite(number) or number <= 0:
        raise ValueError("必须为有限正数")
    return number


def measure(path, info, deadline):
    size, modified, accessed, complete = info.st_blocks * 512, info.st_mtime, 0, True
    pending = [path]
    while pending:
        if time.monotonic() >= deadline:
            return Entry(path, info, size, modified, accessed, False)
        try:
            with os.scandir(pending.pop()) as children:
                for child in children:
                    if time.monotonic() >= deadline:
                        return Entry(path, info, size, modified, accessed, False)
                    item = child.stat(follow_symlinks=False)
                    if item.st_dev != info.st_dev:
                        complete = False
                        continue
                    size += item.st_blocks * 512
                    modified = max(modified, item.st_mtime)
                    if stat.S_ISDIR(item.st_mode):
                        pending.append(child.path)
                    elif stat.S_ISREG(item.st_mode) and child.name != MARKER:
                        accessed = max(accessed, item.st_atime)
        except OSError:
            complete = False
    return Entry(path, info, size, modified, accessed, complete)


def inventory(device):
    home = Path.home().resolve()
    temp = Path(os.environ.get("TMPDIR") or tempfile.gettempdir()).resolve()
    var_tmp = VAR_TMP.resolve()
    simulator = home / "Library/Developer/CoreSimulator"
    support = home / "Library/Application Support"
    protected = [(home / ".velune").resolve(), *(path.resolve() for path in support.glob("Velune*"))]
    sources = (
        ("development_homes", home / ".velune-dev", lambda name: True),
        ("var_tmp", var_tmp, lambda name: name.startswith("velune-") and
         (temp != var_tmp or not name.startswith(TEST_PREFIXES))),
        ("macos_runtime_tmp", DEVELOPMENT_TEMP, lambda name: name.startswith("velune-macos-")),
        ("macos_composer_tmp", DEVELOPMENT_TEMP, lambda name: name.startswith("velune-native-composer-")),
        ("test_tmp", temp, lambda name: name.startswith(TEST_PREFIXES)),
        ("core_simulator", simulator.parent, lambda name: name == simulator.name),
    )
    deadline = time.monotonic() + 12
    groups = {name: [] for name in CATEGORIES}
    for category, directory, matches in sources:
        # TMPDIR may use the macOS /var alias. For the other sources, only scan the expected directories.
        if directory.resolve() != directory:
            continue
        try:
            paths = sorted(directory.iterdir())
        except FileNotFoundError:
            continue
        for path in paths:
            if not matches(path.name) or any(inside(path, p) or inside(p, path) for p in protected):
                continue
            try:
                info = path.lstat()
            except FileNotFoundError:
                continue
            if stat.S_ISDIR(info.st_mode) and info.st_dev == device:
                groups[category].append(measure(path, info, min(deadline, time.monotonic() + 2)))
    return groups


def open_entries(groups):
    paths = {str(entry.path): entry.path for entries in groups.values() for entry in entries}
    if not paths:
        return set()
    try:
        result = subprocess.run(["lsof", "-nP", "-F0n"], capture_output=True, check=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        return None
    if result.stderr:
        return None
    active = set()
    for field in result.stdout.split(b"\0"):
        if not field.startswith(b"n/"):
            continue
        name = os.fsdecode(field[1:]).removeprefix("/System/Volumes/Data/")
        if not name.startswith("/"):
            name = "/" + name
        if name.startswith(("/tmp/", "/var/")):
            name = "/private" + name
        while name:
            if name in paths:
                active.add(paths[name])
            name = name.rpartition("/")[0]
    return active


def timestamp(value):
    return datetime.fromtimestamp(value).astimezone().isoformat(timespec="seconds")


def format_bytes(size):
    for factor, unit in ((GIB, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")):
        if abs(size) >= factor:
            return f"{size / factor:.2f} {unit}"
    return f"{size} B"


def report(min_free_gib):
    volume = {"path": str(DATA_VOLUME), "threshold_bytes": int(min_free_gib * GIB)}
    try:
        device = DATA_VOLUME.stat().st_dev
    except FileNotFoundError:
        return dict(volume, available=False)
    total, used, free = shutil.disk_usage(DATA_VOLUME)
    groups = inventory(device)
    active = open_entries(groups)
    categories = {}
    for name, entries in groups.items():
        modified = [entry.modified for entry in entries]
        categories[name] = {
            "label": CATEGORIES[name], "count": len(entries), "bytes": sum(entry.bytes for entry in entries),
            "size_complete": all(entry.complete for entry in entries),
            "oldest_modified_at": timestamp(min(modified)) if modified else None,
            "newest_modified_at": timestamp(max(modified)) if modified else None,
            "in_use": None if active is None else any(entry.path in active for entry in entries),
        }
    return dict(volume, available=True, total_bytes=total, free_bytes=free, used_percent=100 * used / total,
                below_threshold=free < volume["threshold_bytes"], categories=categories)


def print_report(volume):
    print("\n内置盘")
    if not volume["available"]:
        print(f"未找到内置数据卷 {volume['path']}")
        return
    print(f"{volume['path']}  总量 {format_bytes(volume['total_bytes'])}  "
          f"可用 {format_bytes(volume['free_bytes'])}  占用 {volume['used_percent']:.1f}%")
    if volume["below_threshold"]:
        print(f"!! 内置盘可用空间低于 {format_bytes(volume['threshold_bytes'])}")
    print("类别\t条目数\t估计占用\t最旧修改\t最新修改\t有进程在用")
    for row in volume["categories"].values():
        activity = {False: "否", True: "是", None: "未知"}[row["in_use"]]
        print(f"{row['label']}\t{row['count']}\t{format_bytes(row['bytes'])}"
              f"{'（部分）' if not row['size_complete'] else ''}\t{row['oldest_modified_at'] or '—'}"
              f"\t{row['newest_modified_at'] or '—'}\t{activity}")


def development_marker(path):
    marker = path / MARKER
    try:
        if not stat.S_ISREG(marker.lstat().st_mode):
            return False
        data = json.loads(marker.read_text())
    except (OSError, ValueError):
        return False
    return (isinstance(data, dict) and data.get("schemaVersion") == SCHEMA and
            data.get("purpose") == "development" and re.fullmatch(r"[0-9a-f]{12}", str(data.get("scope"))) is not None)


def reclaim(args):
    try:
        device = DATA_VOLUME.stat().st_dev
    except FileNotFoundError:
        print(f"未找到内置数据卷 {DATA_VOLUME}")
        return int(args.apply)
    before = shutil.disk_usage(DATA_VOLUME).free
    groups = inventory(device)
    ages = {"development_homes": args.development_days * 86400,
            "var_tmp": args.var_tmp_days * 86400, "test_tmp": args.test_hours * 3600}
    active = open_entries(groups)
    print(f"{'回收' if args.apply else '只列出'}内置盘开发数据  扫描前可用 {format_bytes(before)}")
    if active is None:
        print("无法确认进程占用，跳过回收")
        return int(args.apply)

    candidates = []
    now = time.time()
    for category, age in ages.items():
        for entry in groups[category]:
            last_used = max(entry.modified, entry.accessed) if category == "development_homes" else entry.modified
            if (entry.complete and entry.info.st_uid == os.getuid() and entry.path not in active
                    and now - last_used > age
                    and (category != "development_homes" or development_marker(entry.path))):
                candidates.append(entry)
                print(f"可回收 {CATEGORIES[category]}  {format_bytes(entry.bytes):>11}  {entry.path}")
    print(f"共 {len(candidates)} 项，估计占用 {format_bytes(sum(entry.bytes for entry in candidates))}")
    if not args.apply:
        return 0

    active = open_entries({"candidates": candidates})
    if active is None:
        print("无法重新确认进程占用，跳过回收")
        return 1
    before = shutil.disk_usage(DATA_VOLUME).free
    errors = 0
    for entry in candidates:
        if entry.path in active:
            print(f"保留正在使用的目录 {entry.path}")
            continue
        try:
            current = entry.path.lstat()
            original = entry.info
            if (entry.path.resolve() != entry.path or
                    (current.st_dev, current.st_ino, current.st_mtime_ns, current.st_ctime_ns) !=
                    (original.st_dev, original.st_ino, original.st_mtime_ns, original.st_ctime_ns)):
                raise ValueError("目录已变化")
            shutil.rmtree(entry.path)
        except FileNotFoundError:
            continue
        except (OSError, ValueError) as error:
            print(f"回收未完成 {entry.path}：{error}")
            errors += 1
    after = shutil.disk_usage(DATA_VOLUME).free
    print(f"回收前可用 {format_bytes(before)}  回收后可用 {format_bytes(after)}  实际腾出 {format_bytes(after - before)}")
    return int(bool(errors))
