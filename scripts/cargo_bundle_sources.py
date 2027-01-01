
from __future__ import annotations

import re
from pathlib import Path

from source_archive import BundleError, tree_digest


def vendor_cargo_sources(source_root: Path, *, run) -> str:
    cargo_config = source_root / ".cargo" / "config.toml"
    existing_config = cargo_config.read_text(encoding="utf-8") if cargo_config.exists() else ""
    if re.search(r"(?m)^\s*\[source\.(?:crates-io|vendored-sources)\]\s*$", existing_config):
        raise BundleError("Cannot add archive vendoring because .cargo/config.toml already configures Cargo sources")
    configuration = run(
        "cargo",
        "vendor",
        "--locked",
        "--versioned-dirs",
        "--manifest-path",
        "Cargo.toml",
        "vendor",
        cwd=source_root,
    )
    vendor_dir = source_root / "vendor"
    if not vendor_dir.is_dir() or not any(vendor_dir.iterdir()):
        raise BundleError("Cargo vendoring did not produce the locked Rust dependency sources")
    cargo_config.parent.mkdir(parents=True, exist_ok=True)
    cargo_config.write_text(
        existing_config.rstrip() + "\n\n" + configuration.rstrip() + "\n",
        encoding="utf-8",
    )
    return tree_digest(vendor_dir)
