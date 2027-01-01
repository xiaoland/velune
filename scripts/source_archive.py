
from __future__ import annotations

import gzip
import hashlib
import os
import shutil
import tarfile
from pathlib import Path, PurePosixPath


class BundleError(RuntimeError):
    pass


def safe_extract_git_archive(archive: Path, destination: Path, root_name: str) -> Path:
    expected_root = PurePosixPath(root_name)
    source_root = destination / root_name
    with tarfile.open(archive, "r:") as source:
        for member in source:
            member_path = PurePosixPath(member.name)
            if member_path.is_absolute() or ".." in member_path.parts or not member_path.parts:
                raise BundleError(f"Unsafe path in git archive: {member.name}")
            if member_path.parts[0] != root_name:
                raise BundleError(f"Unexpected path in git archive: {member.name}")
            relative = PurePosixPath(*member_path.parts[1:])
            target = destination.joinpath(*member_path.parts)

            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                target.chmod(member.mode & 0o777)
            elif member.isfile():
                target.parent.mkdir(parents=True, exist_ok=True)
                stream = source.extractfile(member)
                if stream is None:
                    raise BundleError(f"Cannot read archived file: {member.name}")
                with stream, target.open("wb") as output:
                    shutil.copyfileobj(stream, output)
                target.chmod(member.mode & 0o777)
            elif member.issym():
                link = PurePosixPath(member.linkname)
                if link.is_absolute():
                    raise BundleError(f"Absolute symlink in git archive: {member.name}")
                stack = list(relative.parts[:-1])
                for component in link.parts:
                    if component in ("", "."):
                        continue
                    if component == "..":
                        if not stack:
                            raise BundleError(f"Symlink escapes source root: {member.name}")
                        stack.pop()
                    else:
                        stack.append(component)
                if (expected_root / PurePosixPath(*stack)).parts[0] != root_name:
                    raise BundleError(f"Symlink escapes source root: {member.name}")
                target.parent.mkdir(parents=True, exist_ok=True)
                target.symlink_to(member.linkname)
            else:
                raise BundleError(f"Unsupported entry in git archive: {member.name}")

    if not source_root.is_dir():
        raise BundleError("Git archive did not contain its expected source root")
    return source_root


def tree_digest(root: Path) -> str:
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*"), key=lambda item: item.relative_to(root).as_posix()):
        relative = path.relative_to(root).as_posix().encode()
        digest.update(relative + b"\0")
        if path.is_symlink():
            digest.update(b"L" + os.readlink(path).encode())
        elif path.is_file():
            digest.update(b"F" + path.read_bytes())
        elif path.is_dir():
            digest.update(b"D")
    return digest.hexdigest()


def normalized_tar_info(info: tarfile.TarInfo, epoch: int) -> tarfile.TarInfo:
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    info.mtime = epoch
    info.pax_headers = {}
    return info


def write_deterministic_tar_gz(source_root: Path, archive: Path, prefix: str, epoch: int) -> None:
    with archive.open("wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w", format=tarfile.PAX_FORMAT) as tar:
            paths = [source_root, *sorted(source_root.rglob("*"), key=lambda item: item.relative_to(source_root).as_posix())]
            for path in paths:
                relative = Path() if path == source_root else path.relative_to(source_root)
                arcname = (PurePosixPath(prefix) / PurePosixPath(relative.as_posix())).as_posix()
                info = normalized_tar_info(tar.gettarinfo(str(path), arcname=arcname), epoch)
                if path.is_file() and not path.is_symlink():
                    with path.open("rb") as stream:
                        tar.addfile(info, stream)
                else:
                    tar.addfile(info)
