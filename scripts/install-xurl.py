#!/usr/bin/env python3

import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

SOURCE = "https://github.com/Xuanwo/xurl"
REVISION = "24eedb2ff2b141b025efa1a1658fd7f3e88cdd01"
ROOT = Path(__file__).resolve().parents[1]
DESTINATION = ROOT / "build-output/runtime-support/xurl"
EXECUTABLE = Path("bin/xurl.exe" if os.name == "nt" else "bin/xurl")
ARTIFACTS = (EXECUTABLE, Path("LICENSE"), Path("REVISION"))
MAC_RECEIPT = Path(".macos-build.json")


def publish(stage: Path, destination: Path, artifacts) -> None:
    (destination / "bin").mkdir(parents=True, exist_ok=True)
    for path in artifacts:
        (stage / path).replace(destination / path)


def install(destination: Path, repository: str, revision: str, architecture=None) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".xurl-", dir=destination.parent) as temporary:
        temporary = Path(temporary)
        source = temporary / "source"
        subprocess.run(["git", "init", "--quiet", str(source)], check=True)
        subprocess.run(
            ["git", "fetch", "--quiet", "--depth=1", repository, revision], cwd=source, check=True
        )
        resolved = subprocess.check_output(["git", "rev-parse", "FETCH_HEAD"], cwd=source, text=True).strip()
        if resolved != revision:
            raise ValueError(f"xURL source resolved to {resolved}, expected {revision}")
        subprocess.run(
            ["git", "-c", "core.autocrlf=false", "checkout", "--quiet", "--detach", resolved],
            cwd=source, check=True,
        )

        stage = temporary / "install"
        subprocess.run(
            ["cargo", "install", "--path", "xurl-cli", "--locked", "--root", str(stage), "--no-track"],
            cwd=source, check=True,
        )
        subprocess.run([str(stage / EXECUTABLE), "--version"], check=True)
        shutil.copyfile(source / "LICENSE", stage / "LICENSE")
        (stage / "REVISION").write_bytes(f"{resolved}\n".encode("ascii"))

        artifacts = ARTIFACTS
        if architecture:
            subprocess.run(["/usr/bin/lipo", str(stage / EXECUTABLE), "-verify_arch", architecture], check=True)
            (stage / MAC_RECEIPT).write_text(json.dumps(mac_receipt(stage, revision, architecture)))
            artifacts = (*artifacts, MAC_RECEIPT)
        publish(stage, destination, artifacts)


def mac_receipt(directory: Path, revision: str, architecture: str) -> dict:
    from build_source import digest

    return {"revision": revision, "architecture": architecture,
            "artifacts": {path.as_posix(): digest(directory / path) for path in ARTIFACTS}}


def valid_mac_install(directory: Path, revision: str, architecture: str) -> bool:
    try:
        return (os.access(directory / EXECUTABLE, os.X_OK)
                and (directory / "REVISION").read_text().strip() == revision
                and json.loads((directory / MAC_RECEIPT).read_text()) == mac_receipt(directory, revision, architecture))
    except (OSError, ValueError):
        return False


def ensure_mac_install(destination: Path, cache: Path, revision: str, architecture: str) -> None:
    from build_lock import FileLock

    if valid_mac_install(destination, revision, architecture):
        return
    shared = cache / architecture / revision
    with FileLock(shared.with_suffix(".lock")):
        if not valid_mac_install(shared, revision, architecture):
            install(shared, SOURCE, revision, architecture)
        destination.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".xurl-copy-", dir=destination.parent) as temporary:
            stage = Path(temporary)
            (stage / "bin").mkdir()
            artifacts = (*ARTIFACTS, MAC_RECEIPT)
            for path in artifacts:
                shutil.copy2(shared / path, stage / path)
            publish(stage, destination, artifacts)
    print(f"xURL 已准备：{destination}")


def main() -> int:
    try:
        architecture = platform.machine() if sys.platform == "darwin" else None
        if sys.argv[1:] == ["--ensure"] and architecture:
            cache = Path.home() / "Library/Caches/VeluneBuild/runtime-support/xurl"
            ensure_mac_install(DESTINATION, cache, REVISION, architecture)
        elif not sys.argv[1:]:
            install(DESTINATION, SOURCE, REVISION, architecture)
        else:
            raise ValueError("用法：install-xurl.py [--ensure（限 Mac）]")
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"xURL install: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
