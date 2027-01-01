
from __future__ import annotations

import hashlib
import json
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from source_archive import BundleError, tree_digest


def vendor_android_sources(source_root: Path) -> dict[str, object]:
    lockfile = source_root / "app/android/app/gradle.lockfile"
    if not lockfile.is_file():
        raise BundleError("Android Gradle lockfile is required to archive its linked dependency sources")

    sources_root = source_root / "android-sources"
    entries: list[dict[str, object]] = []
    no_source_artifacts = {
        "androidx.compose:compose-bom": "BOM metadata only; contains no linked code",
        "io.opentelemetry:opentelemetry-bom": "BOM metadata only; contains no linked code",
        "org.jetbrains.kotlin:kotlin-bom": "BOM metadata only; contains no linked code",
        "org.jetbrains.kotlinx:kotlinx-coroutines-bom": "BOM metadata only; contains no linked code",
        "org.jetbrains.kotlinx:kotlinx-serialization-bom": "BOM metadata only; contains no linked code",
        "org.jetbrains.kotlin:kotlin-stdlib-common": "multiplatform metadata; sources are included in kotlin-stdlib",
    }
    coordinates: list[tuple[str, str, str]] = []
    for line in lockfile.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#") or "=" not in line:
            continue
        key = line.split("=", 1)[0]
        pieces = key.rsplit(":", 2)
        if len(pieces) != 3:
            if key == "empty":
                continue
            raise BundleError(f"Unrecognized Gradle lock entry: {line}")
        group, name, version = pieces
        coordinates.append((group, name, version))

    unique_coordinates = sorted(set(coordinates))
    for group, name, version in unique_coordinates:
        coordinate = f"{group}:{name}:{version}"
        if f"{group}:{name}" in no_source_artifacts:
            continue
        artifact = f"{name}-{version}-sources.jar"
        relative = Path(group.replace(".", "/")) / name / version / artifact
        destination = sources_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        path = relative.as_posix()
        source_url = None
        errors: list[str] = []
        for repository in (
            "https://dl.google.com/dl/android/maven2/",
            "https://repo.maven.apache.org/maven2/",
        ):
            url = repository + path
            try:
                with urlopen(Request(url, headers={"User-Agent": "Velune-source-bundle/1"}), timeout=45) as response:
                    payload = response.read()
                if not payload:
                    errors.append(f"empty source artifact at {url}")
                    continue
                destination.write_bytes(payload)
                source_url = url
                break
            except (HTTPError, URLError, TimeoutError) as error:
                errors.append(f"{url}: {error}")
        if source_url is None:
            raise BundleError(
                f"Could not retrieve the locked Android source artifact for {coordinate}; "
                + "; ".join(errors)
            )
        entries.append(
            {
                "coordinate": coordinate,
                "source_url": source_url,
                "archive_path": (Path("android-sources") / relative).as_posix(),
                "sha256": hashlib.sha256(destination.read_bytes()).hexdigest(),
            }
        )

    manifest = {
        "lockfile": "app/android/app/gradle.lockfile",
        "source_artifact_count": len(entries),
        "excluded_metadata": no_source_artifacts,
        "artifacts": entries,
    }
    (source_root / "ANDROID-SOURCES.json").write_text(
        json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8"
    )
    return {
        "source_artifact_count": len(entries),
        "source_tree_sha256": tree_digest(sources_root),
        "manifest_sha256": hashlib.sha256((source_root / "ANDROID-SOURCES.json").read_bytes()).hexdigest(),
    }
