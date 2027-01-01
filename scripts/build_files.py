"""Small atomic file and tree operations shared by build support tools."""
import fnmatch
import os
import shutil
import tempfile
from pathlib import Path

from build_source import digest


def write(path, data):
    path = Path(path)
    if path.is_file() and path.read_bytes() == data:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".velune-write-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as output:
            output.write(data)
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)
    return True


def copy(source, destination):
    source, destination = Path(source), Path(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    if source.is_symlink():
        target = os.readlink(source)
        if destination.is_symlink() and os.readlink(destination) == target:
            return False
        if destination.exists() and destination.is_dir() and not destination.is_symlink():
            shutil.rmtree(destination)
        else:
            destination.unlink(missing_ok=True)
        destination.symlink_to(target, target_is_directory=source.is_dir())
        return True
    if destination.is_symlink():
        destination.unlink()
    if destination.is_file() and source.stat().st_size == destination.stat().st_size and digest(source) == digest(destination):
        os.chmod(destination, source.stat().st_mode & 0o777)
        return False
    fd, temporary = tempfile.mkstemp(prefix=".velune-copy-", dir=destination.parent)
    os.close(fd)
    try:
        shutil.copy2(source, temporary)
        os.replace(temporary, destination)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)
    return True


def sync(source, destination, prune=False, includes=()):
    source, destination = Path(source), Path(destination)
    if not source.is_dir():
        raise ValueError(f"同步来源不是目录：{source}")
    if destination.is_symlink():
        raise ValueError(f"拒绝写入符号链接目录：{destination}")
    destination.mkdir(parents=True, exist_ok=True)
    selected = lambda name: not includes or any(fnmatch.fnmatch(name, pattern) for pattern in includes)
    wanted = set()
    for directory, folders, files in os.walk(source, followlinks=False):
        base = Path(directory)
        links = [name for name in folders if (base / name).is_symlink()]
        folders[:] = [name for name in folders if name not in links]
        for name in files + links:
            relative = (base / name).relative_to(source)
            if selected(relative.as_posix()):
                wanted.add(relative.as_posix())
                copy(base / name, destination / relative)
    if prune:
        for directory, folders, files in os.walk(destination, topdown=False, followlinks=False):
            base = Path(directory)
            for name in files + [name for name in folders if (base / name).is_symlink()]:
                path = base / name
                relative = path.relative_to(destination).as_posix()
                if selected(relative) and relative not in wanted:
                    path.unlink()
            for name in folders:
                path = base / name
                if not path.is_symlink() and not any(path.iterdir()):
                    path.rmdir()
