
from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from source_archive import BundleError, tree_digest


def vendor_swift_sources(source_root: Path) -> dict[str, object]:
    resolved_files = [
        source_root / "Package.resolved",
        source_root / "app/ios/Velune.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved",
    ]
    pins: dict[tuple[str, str], dict[str, str]] = {}
    for resolved_file in resolved_files:
        if not resolved_file.is_file():
            continue
        try:
            state = json.loads(resolved_file.read_text(encoding="utf-8"))
            package_pins = state["pins"]
            for pin in package_pins:
                location = pin["location"].removesuffix(".git")
                revision = pin["state"]["revision"]
                identity = pin.get("identity") or location.rstrip("/").split("/")[-1]
                pins[(location, revision)] = {"identity": identity, "version": pin["state"].get("version", "")}
        except (KeyError, TypeError, json.JSONDecodeError) as error:
            raise BundleError(f"Could not parse Swift Package.resolved {resolved_file}: {error}") from error

    swift_root = source_root / "swift-sources"
    entries: list[dict[str, str]] = []
    for (location, revision), package in sorted(pins.items()):
        if not location.startswith("https://github.com/"):
            raise BundleError(f"Unsupported Swift package source URL: {location}")
        identity = re.sub(r"[^A-Za-z0-9._-]", "_", package["identity"])
        filename = f"{identity}-{revision}.tar.gz"
        destination = swift_root / filename
        destination.parent.mkdir(parents=True, exist_ok=True)
        source_url = f"{location}/archive/{revision}.tar.gz"
        try:
            with urlopen(Request(source_url, headers={"User-Agent": "Velune-source-bundle/1"}), timeout=90) as response:
                payload = response.read()
        except (HTTPError, URLError, TimeoutError) as error:
            raise BundleError(f"Could not retrieve Swift source for {package['identity']} at {revision}: {error}") from error
        if not payload:
            raise BundleError(f"Swift source archive is empty for {package['identity']} at {revision}")
        destination.write_bytes(payload)
        entries.append(
            {
                "identity": package["identity"],
                "version": package["version"],
                "repository": location,
                "revision": revision,
                "source_url": source_url,
                "archive_path": (Path("swift-sources") / filename).as_posix(),
                "sha256": hashlib.sha256(payload).hexdigest(),
            }
        )
    manifest = {"pin_count": len(entries), "packages": entries}
    (source_root / "SWIFT-SOURCES.json").write_text(
        json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8"
    )
    return {
        "pin_count": len(entries),
        "source_tree_sha256": tree_digest(swift_root),
        "manifest_sha256": hashlib.sha256((source_root / "SWIFT-SOURCES.json").read_bytes()).hexdigest(),
    }
