#!/usr/bin/env python3

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from android_bundle_sources import vendor_android_sources
from cargo_bundle_sources import vendor_cargo_sources
from go_bundle_sources import (
    GO_MINIMUM,
    RELAYKIT_GO_MOD,
    RELAYKIT_MODULE,
    module_version,
    parse_go_version,
    vendor_relaykit_sources,
    vendor_tunwg_sources,
)
from javascript_bundle_sources import vendor_mermaid_sources, vendor_npm_sources, vendor_preferred_js_sources
from release_assets import artifact_name, full_tag_commit
from source_archive import BundleError, safe_extract_git_archive, write_deterministic_tar_gz
from swift_bundle_sources import vendor_swift_sources
from windows_bundle_sources import vendor_windows_sources

ROOT = Path(__file__).resolve().parents[1]
SUPPORTED_PLATFORMS = {"macos", "windows", "android", "ios"}


def run(*args: str, cwd: Path = ROOT, env: dict[str, str] | None = None) -> str:
    try:
        result = subprocess.run(args, cwd=cwd, env=env, check=True, text=True, capture_output=True)
    except FileNotFoundError as error:
        raise BundleError(f"Required command not found: {args[0]}") from error
    except subprocess.CalledProcessError as error:
        detail = error.stderr.strip() or error.stdout.strip()
        raise BundleError(f"Command failed: {' '.join(args)}\n{detail}") from error
    return result.stdout.strip()


def main() -> int:
    from build_source import source_tree_digest

    parser = argparse.ArgumentParser(description='Create the corresponding source archive for an exact release tag and commit.')
    parser.add_argument("--tag", required=True, help="Release tag name (without refs/tags/)")
    parser.add_argument("--commit", required=True, help="Full 40-character source commit SHA")
    parser.add_argument("--output-dir", required=True, type=Path, help="Directory for the source archive")
    parser.add_argument(
        "--platforms",
        required=True,
        nargs="+",
        choices=sorted(SUPPORTED_PLATFORMS),
        help="Platforms whose binaries this source archive must cover",
    )
    args = parser.parse_args()

    platforms = sorted(set(args.platforms))
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", args.tag):
        raise BundleError("Tag must be a single safe ref name")
    if not re.fullmatch(r"[0-9a-fA-F]{40}", args.commit):
        raise BundleError("--commit must be the full 40-character Git SHA")

    commit = args.commit.lower()
    try:
        tagged_commit = full_tag_commit(args.tag, ROOT)
    except subprocess.CalledProcessError as error:
        raise BundleError(f"Missing or invalid release tag: {args.tag}") from error
    if tagged_commit.lower() != commit:
        raise BundleError(f"Tag {args.tag} resolves to {tagged_commit}, not supplied commit {commit}")
    epoch = int(run("git", "show", "-s", "--format=%ct", commit))

    archive_module = run("git", "show", f"{commit}:{RELAYKIT_GO_MOD.as_posix()}")
    relaykit_version = module_version(archive_module)
    relaykit_match = re.fullmatch(r"v\d+\.\d+\.\d+-0\.\d{14}-([0-9a-f]{12})", relaykit_version)
    if relaykit_match is None:
        raise BundleError(f"Could not parse the RelayKit commit from {relaykit_version}")
    relaykit_commit = relaykit_match.group(1)

    go_output = run("go", "version")
    go_tuple = parse_go_version(go_output)
    if go_tuple < GO_MINIMUM:
        raise BundleError(f"Go 1.25.1 or later is required to vendor RelayKit; found {go_output}")

    output_dir = args.output_dir.resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    archive_name = artifact_name("source", "all", args.tag)
    output = output_dir / archive_name
    root_name = f"velune-{args.tag}"
    environment = os.environ.copy()
    environment["GOWORK"] = "off"
    environment["GOTOOLCHAIN"] = "local"

    with tempfile.TemporaryDirectory(prefix=".velune-source-bundle-", dir=output_dir) as temporary:
        temporary_root = Path(temporary)
        git_archive = temporary_root / "source.tar"
        run("git", "archive", "--format=tar", f"--prefix={root_name}/", "--output", str(git_archive), commit)
        source_root = safe_extract_git_archive(git_archive, temporary_root, root_name)

        windows_sources = vendor_windows_sources(source_root, run=run) if "windows" in platforms else None
        tunwg_sources = None
        if "macos" in platforms and (source_root / "scripts/install-hapi-tunwg.sh").is_file():
            tunwg_sources = vendor_tunwg_sources(source_root, environment, go_output, run=run)

        cargo_vendor_sha256 = vendor_cargo_sources(source_root, run=run)
        cargo_output = run("cargo", "--version", cwd=source_root)
        android_sources = vendor_android_sources(source_root)
        swift_sources = vendor_swift_sources(source_root)
        npm_sources = vendor_npm_sources(source_root)
        mermaid_sources = vendor_mermaid_sources(source_root)
        preferred_js_sources = vendor_preferred_js_sources(source_root)
        relaykit_vendor_sha256 = vendor_relaykit_sources(source_root, environment, relaykit_version, run=run)

        manifest = {
            "source_tag": args.tag,
            "source_commit": commit,
            "corresponding_platforms": platforms,
            "relaykit_module": RELAYKIT_MODULE,
            "relaykit_version": relaykit_version,
            "relaykit_commit_prefix": relaykit_commit,
            "cargo_version": cargo_output,
            "android_source_artifacts": android_sources,
            "swift_sources": swift_sources,
            "npm_sources": npm_sources,
            "mermaid_sources": mermaid_sources,
            "preferred_js_sources": preferred_js_sources,
            "tunwg_sources": tunwg_sources,
            "windows_sources": windows_sources,
            "go_version": go_output,
            "cargo_vendor_sha256": cargo_vendor_sha256,
            "source_tree_sha256": source_tree_digest(source_root),
            "vendored_source_sha256": relaykit_vendor_sha256,
        }
        (source_root / "SOURCE-ARCHIVE.json").write_text(
            json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8"
        )

        temporary_output = temporary_root / archive_name
        write_deterministic_tar_gz(source_root, temporary_output, root_name, epoch)
        os.replace(temporary_output, output)

    digest = hashlib.sha256(output.read_bytes()).hexdigest()
    print(f"Created {output} ({digest})")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except BundleError as error:
        print(f"source bundle: {error}", file=sys.stderr)
        raise SystemExit(2)
