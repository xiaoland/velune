
from __future__ import annotations

import base64
import hashlib
import io
import json
import re
import tarfile
from pathlib import Path, PurePosixPath
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from source_archive import BundleError, tree_digest


def vendor_npm_sources(source_root: Path) -> dict[str, object]:
    lockfile = source_root / "packages/agent-runtime/runtime-support/package-lock.json"
    lock = json.loads(lockfile.read_text(encoding="utf-8"))
    package_sources: list[tuple[str, dict[str, object]]] = []
    for path, package in lock.get("packages", {}).items():
        if not path or not path.startswith("node_modules/") or not package.get("resolved"):
            continue
        if not package.get("integrity"):
            raise BundleError(f"npm source package lacks an integrity value: {path}")
        package_sources.append((path, package))

    npm_root = source_root / "npm-sources"
    entries: list[dict[str, str]] = []
    for package_path, package in sorted(package_sources):
        name = str(package_path.removeprefix("node_modules/")).replace("/", "_").replace("@", "")
        filename = f"{name}-{package['version']}.tgz"
        destination = npm_root / filename
        destination.parent.mkdir(parents=True, exist_ok=True)
        source_url = str(package["resolved"])
        try:
            with urlopen(Request(source_url, headers={"User-Agent": "Velune-source-bundle/1"}), timeout=60) as response:
                payload = response.read()
        except (HTTPError, URLError, TimeoutError) as error:
            raise BundleError(f"Could not retrieve npm source for {package_path}: {error}") from error
        if not payload:
            raise BundleError(f"npm source archive is empty for {package_path}")
        integrity = str(package["integrity"])
        algorithm, encoded = integrity.split("-", 1)
        digest = hashlib.new(algorithm, payload).digest()
        if base64.b64encode(digest).decode("ascii") != encoded:
            raise BundleError(f"npm source integrity does not match package-lock.json for {package_path}")
        destination.write_bytes(payload)
        entries.append(
            {
                "package": package_path.removeprefix("node_modules/"),
                "version": str(package["version"]),
                "source_url": source_url,
                "integrity": integrity,
                "archive_path": (Path("npm-sources") / filename).as_posix(),
                "sha256": hashlib.sha256(payload).hexdigest(),
            }
        )
    manifest = {"package_count": len(entries), "packages": entries}
    (source_root / "NPM-SOURCES.json").write_text(
        json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8"
    )
    return {
        "package_count": len(entries),
        "source_tree_sha256": tree_digest(npm_root),
        "manifest_sha256": hashlib.sha256((source_root / "NPM-SOURCES.json").read_bytes()).hexdigest(),
    }


def vendor_mermaid_sources(source_root: Path) -> dict[str, object]:
    metadata_path = source_root / "app/mac/Licenses/Mermaid/SOURCES.json"
    try:
        metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise BundleError(f"Could not read the pinned Mermaid source map metadata: {error}") from error
    if (
        metadata.get("package") != "mermaid"
        or metadata.get("version") != "11.12.0"
        or metadata.get("bundled_file") != "app/mac/Assets/Artifacts/mermaid.min.js"
        or metadata.get("source_map_path") != "package/dist/mermaid.min.js.map"
    ):
        raise BundleError("Unexpected Mermaid source map metadata")

    url = metadata.get("source_url")
    integrity = metadata.get("integrity")
    if url != "https://registry.npmjs.org/mermaid/-/mermaid-11.12.0.tgz" or not isinstance(integrity, str):
        raise BundleError("Mermaid source map metadata must name its exact npm package tarball and integrity")
    try:
        with urlopen(Request(url, headers={"User-Agent": "Velune-source-bundle/1"}), timeout=90) as response:
            payload = response.read()
    except (HTTPError, URLError, TimeoutError) as error:
        raise BundleError(f"Could not retrieve the exact Mermaid source package: {error}") from error
    algorithm, encoded = integrity.split("-", 1)
    if algorithm != "sha512":
        raise BundleError(f"Unsupported Mermaid npm integrity algorithm: {algorithm}")
    if base64.b64encode(hashlib.new(algorithm, payload).digest()).decode("ascii") != encoded:
        raise BundleError("Mermaid npm tarball integrity does not match app/mac/Licenses/Mermaid/SOURCES.json")

    expected_asset = source_root / "app/mac/Assets/Artifacts/mermaid.min.js"
    if hashlib.sha256(expected_asset.read_bytes()).hexdigest() != metadata.get("bundled_file_sha256"):
        raise BundleError("The tracked Mermaid bundle no longer matches its pinned package metadata")

    try:
        with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as package:
            asset = package.extractfile("package/dist/mermaid.min.js")
            source_map = package.extractfile(metadata["source_map_path"])
            if asset is None or source_map is None:
                raise BundleError("Mermaid npm tarball is missing its bundled asset or source map")
            asset_bytes = asset.read()
            source_map_bytes = source_map.read()
    except (KeyError, OSError, tarfile.TarError) as error:
        raise BundleError(f"Could not read Mermaid distribution and source map: {error}") from error
    asset_digest = hashlib.sha256(asset_bytes).hexdigest()
    source_map_digest = hashlib.sha256(source_map_bytes).hexdigest()
    if asset_digest != metadata["bundled_file_sha256"]:
        raise BundleError("The npm Mermaid distribution is not the exact bundle shipped by Velune")
    if source_map_digest != metadata["source_map_sha256"]:
        raise BundleError("The Mermaid source map changed from its pinned digest")
    try:
        source_map_data = json.loads(source_map_bytes)
        sources = source_map_data["sources"]
        contents = source_map_data["sourcesContent"]
    except (KeyError, TypeError, json.JSONDecodeError) as error:
        raise BundleError(f"Mermaid source map has no embedded source content: {error}") from error
    if not sources or len(sources) != len(contents) or not all(isinstance(item, str) and item for item in contents):
        raise BundleError("Mermaid source map does not contain complete source for every bundled module")

    source_root_dir = source_root / "mermaid-sources"
    source_root_dir.mkdir(parents=True, exist_ok=True)
    destination = source_root_dir / f"mermaid-{metadata['version']}.min.js.map"
    destination.write_bytes(source_map_bytes)
    manifest = {
        "package": metadata["package"],
        "version": metadata["version"],
        "source_url": url,
        "integrity": integrity,
        "bundled_file": metadata["bundled_file"],
        "bundled_file_sha256": asset_digest,
        "archive_path": destination.relative_to(source_root).as_posix(),
        "source_map_sha256": source_map_digest,
        "embedded_source_count": len(contents),
    }
    manifest_path = source_root / "MERMAID-SOURCES.json"
    manifest_path.write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    return {
        "embedded_source_count": len(contents),
        "source_tree_sha256": tree_digest(source_root_dir),
        "manifest_sha256": hashlib.sha256(manifest_path.read_bytes()).hexdigest(),
    }


def vendor_preferred_js_sources(source_root: Path) -> dict[str, object]:
    metadata_path = source_root / "app/mac/Licenses/Mermaid/PREFERRED-SOURCE-SUPPLEMENTS.json"
    try:
        metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise BundleError(f"Could not read preferred JavaScript source metadata: {error}") from error
    archives = metadata.get("archives")
    if metadata.get("schema") != 1 or not isinstance(archives, list) or len(archives) != 28:
        raise BundleError("Preferred JavaScript source metadata must contain the reviewed 28-source set")

    output_root = source_root / "javascript-sources"
    output_root.mkdir(parents=True, exist_ok=True)
    entries: list[dict[str, object]] = []
    for item in archives:
        if not isinstance(item, dict):
            raise BundleError("Malformed preferred JavaScript source entry")
        name = item.get("name")
        version = item.get("version")
        revision = item.get("rev")
        binding = item.get("binding")
        relative = PurePosixPath(str(item.get("path", "")))
        expected_sha = item.get("sha256")
        is_protobuf_inputs = name == "protobuf well-known-type grammar inputs"
        if (
            not isinstance(name, str)
            or not isinstance(version, str)
            or not isinstance(revision, str)
            or not re.fullmatch(r"[0-9a-f]{40}", revision)
            or not isinstance(binding, str)
            or not relative.parts
            or relative.is_absolute()
            or ".." in relative.parts
            or (not is_protobuf_inputs and (not isinstance(expected_sha, str) or not re.fullmatch(r"[0-9a-f]{64}", expected_sha)))
        ):
            raise BundleError(f"Invalid preferred JavaScript source metadata for {name!r}")

        if is_protobuf_inputs:
            if item.get("repo") != "https://github.com/protocolbuffers/protobuf" or not isinstance(item.get("files"), list):
                raise BundleError("Invalid protobuf well-known-type source metadata")
            input_root = output_root / "protobuf-wkt-inputs-36.2"
            file_entries: list[dict[str, str]] = []
            for source in item["files"]:
                if not isinstance(source, dict):
                    raise BundleError("Malformed protobuf grammar input entry")
                source_path = PurePosixPath(str(source.get("path", "")))
                source_url = source.get("url")
                source_sha = source.get("sha256")
                if (
                    source_path.is_absolute()
                    or not source_path.parts
                    or ".." in source_path.parts
                    or not isinstance(source_url, str)
                    or not source_url.startswith(f"https://raw.githubusercontent.com/protocolbuffers/protobuf/{revision}/")
                    or not isinstance(source_sha, str)
                    or not re.fullmatch(r"[0-9a-f]{64}", source_sha)
                ):
                    raise BundleError("Invalid protobuf grammar input URL, path, or digest")
                destination = input_root.joinpath(*source_path.parts)
                destination.parent.mkdir(parents=True, exist_ok=True)
                try:
                    with urlopen(Request(source_url, headers={"User-Agent": "Velune-source-bundle/1"}), timeout=60) as response:
                        payload = response.read()
                except (HTTPError, URLError, TimeoutError) as error:
                    raise BundleError(f"Could not retrieve protobuf grammar input {source_path}: {error}") from error
                if hashlib.sha256(payload).hexdigest() != source_sha:
                    raise BundleError(f"Protobuf grammar input digest changed: {source_path}")
                destination.write_bytes(payload)
                file_entries.append({
                    "path": destination.relative_to(source_root).as_posix(),
                    "source_url": source_url,
                    "sha256": source_sha,
                })
            entry = {
                "name": name,
                "version": version,
                "repository": item["repo"],
                "revision": revision,
                "binding": binding,
                "source_directory": input_root.relative_to(source_root).as_posix(),
                "source_file_count": len(file_entries),
                "source_files": file_entries,
            }
            entries.append(entry)
            continue

        source_url = item.get("url")
        repo = item.get("repo")
        if (
            not isinstance(repo, str)
            or not repo.startswith("https://github.com/")
            or not isinstance(source_url, str)
            or source_url != f"https://codeload.github.com/{repo.removeprefix('https://github.com/')}/tar.gz/{revision}"
        ):
            raise BundleError(f"Unexpected preferred-source repository URL for {name}")
        destination = output_root.joinpath(*relative.parts)
        destination.parent.mkdir(parents=True, exist_ok=True)
        try:
            with urlopen(Request(source_url, headers={"User-Agent": "Velune-source-bundle/1"}), timeout=90) as response:
                payload = response.read()
        except (HTTPError, URLError, TimeoutError) as error:
            raise BundleError(f"Could not retrieve preferred source for {name}@{version}: {error}") from error
        actual_sha = hashlib.sha256(payload).hexdigest()
        if actual_sha != expected_sha:
            raise BundleError(f"Preferred source archive digest changed for {name}@{version}")
        destination.write_bytes(payload)
        entries.append({
            "name": name,
            "version": version,
            "repository": repo,
            "revision": revision,
            "binding": binding,
            "source_url": source_url,
            "archive_path": destination.relative_to(source_root).as_posix(),
            "sha256": actual_sha,
        })

    manifest = {
        "source_set": "Mermaid embedded bundle and runtime-support preferred-source supplements",
        "supplement_count": len(entries),
        "supplements": entries,
        "runtime_npm_source_already_preferred": metadata.get("runtime_npm_already_preferred", []),
        "conditions": metadata.get("conditions", []),
    }
    manifest_path = source_root / "PREFERRED-JS-SOURCES.json"
    manifest_path.write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    return {
        "supplement_count": len(entries),
        "source_tree_sha256": tree_digest(output_root),
        "manifest_sha256": hashlib.sha256(manifest_path.read_bytes()).hexdigest(),
    }
