
from __future__ import annotations

import json
import re
import tempfile
from pathlib import Path

from source_archive import BundleError, safe_extract_git_archive, tree_digest

RELAYKIT_GO_MOD = Path("packages/ai-provider/relaykit-bridge/go.mod")
RELAYKIT_MODULE = "github.com/QuantumNous/new-api/relaykit"
TUNWG_PIN = Path("app/mac/Licenses/Tunwg/UPSTREAM.json")
GO_MINIMUM = (1, 25, 1)


def module_version(go_mod: str) -> str:
    match = re.search(rf"(?m)^\s*(?:require\s+)?{re.escape(RELAYKIT_MODULE)}\s+(v\S+)\s*$", go_mod)
    if not match:
        raise BundleError(f"Could not find the pinned {RELAYKIT_MODULE} version in go.mod")
    version = match.group(1)
    pseudo = re.fullmatch(r"v\d+\.\d+\.\d+-0\.\d{14}-([0-9a-f]{12})", version)
    if not pseudo:
        raise BundleError(f"Expected a commit-pinned Go pseudo-version, found {version}")
    return version


def parse_go_version(output: str) -> tuple[int, int, int]:
    match = re.search(r"\bgo(\d+)\.(\d+)(?:\.(\d+))?\b", output)
    if not match:
        raise BundleError(f"Could not parse Go version from: {output}")
    return tuple(int(part or 0) for part in match.groups())


def vendor_tunwg_sources(source_root: Path, environment: dict[str, str], go_version: str, *, run) -> dict[str, object]:
    pin = json.loads((source_root / TUNWG_PIN).read_text(encoding="utf-8"))
    if parse_go_version(go_version) < parse_go_version(f"go{pin['go_version']}"):
        raise BundleError(f"Go {pin['go_version']} or later is required to vendor Tunwg; found {go_version}")

    with tempfile.TemporaryDirectory(prefix="tunwg-", dir=source_root.parent) as temporary:
        repository = Path(temporary)
        run("git", "init", "--quiet", cwd=repository)
        run("git", "fetch", "--quiet", "--depth=1", pin["repository"], f"refs/tags/{pin['release']}", cwd=repository)
        revision = run("git", "rev-parse", "FETCH_HEAD^{commit}", cwd=repository)
        if revision != pin["revision"]:
            raise BundleError(f"Tunwg {pin['release']} points to {revision}, expected {pin['revision']}")
        archive = repository / "tunwg.tar"
        run("git", "archive", "--format=tar", "--prefix=tunwg-sources/", "--output", str(archive), revision, cwd=repository)
        tunwg_root = safe_extract_git_archive(archive, source_root, "tunwg-sources")

    go_mod = tunwg_root / "go.mod"
    go_sum = tunwg_root / "go.sum"
    original_mod = go_mod.read_bytes()
    original_sum = go_sum.read_bytes()
    run("go", "mod", "vendor", cwd=tunwg_root, env=environment)
    if go_mod.read_bytes() != original_mod or go_sum.read_bytes() != original_sum:
        raise BundleError("Tunwg vendoring changed the upstream Go module locks")
    checksums = {(name, version): digest for name, version, digest in (line.split() for line in original_sum.decode().splitlines())}
    vendor_dir = tunwg_root / "vendor"
    vendored = {
        (fields[1], fields[2])
        for fields in (line.split() for line in (vendor_dir / "modules.txt").read_text(encoding="utf-8").splitlines())
        if len(fields) == 3 and fields[0] == "#"
    }
    modules = []
    for name, version in sorted(pin["linked_modules"].items()):
        checksum = checksums.get((name, version))
        if (name, version) not in vendored or not checksum:
            raise BundleError(f"Tunwg linked module {name}@{version} is absent from the vendored locked source")
        modules.append({"module": name, "version": version, "go_sum": checksum})

    return {
        "repository": pin["repository"],
        "release": pin["release"],
        "revision": revision,
        "go_version": pin["go_version"],
        "darwin_assets": pin["assets"],
        "linked_modules": modules,
        "source_path": tunwg_root.relative_to(source_root).as_posix(),
        "source_tree_sha256": tree_digest(tunwg_root),
    }



def vendor_relaykit_sources(source_root: Path, environment: dict[str, str], version: str, *, run) -> str:
    module_dir = source_root / RELAYKIT_GO_MOD.parent
    run("go", "mod", "vendor", cwd=module_dir, env=environment)
    vendor_modules = module_dir / "vendor" / "modules.txt"
    if not vendor_modules.is_file() or not any(
        line.strip() == f"# {RELAYKIT_MODULE} {version}"
        for line in vendor_modules.read_text(encoding="utf-8").splitlines()
    ):
        raise BundleError("Go vendoring did not include the exact RelayKit module version")
    return tree_digest(module_dir / "vendor")
