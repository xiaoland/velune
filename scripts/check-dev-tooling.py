#!/usr/bin/env python3
"""Run the dev-tooling gates for Python, local configuration and Rust dependencies.

Usage: python3 -B scripts/check-dev-tooling.py [ruff] [personal-config] [deny]   (no argument runs all)
Tools: ruff 0.17.x, cargo-deny 0.22.x, cargo-nextest 0.9.x (see docs/development/validation.md).
"""

import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GATES = {
    "ruff": ["ruff", "check", "scripts"],
    "personal-config": [sys.executable, "-B", "scripts/check-personal-config.py"],
    "deny": ["cargo", "deny", "--locked", "check"],
}


def main(names):
    names = names or list(GATES)
    unknown = [name for name in names if name not in GATES]
    if unknown:
        print(f"未知检查：{', '.join(unknown)}（可选 {', '.join(GATES)}）", file=sys.stderr)
        return 2
    failed = []
    for name in names:
        command = GATES[name]
        if shutil.which(command[0]) is None or (name == "deny" and shutil.which("cargo-deny") is None):
            print(f"{name}: 找不到 {command[0] if name == 'ruff' else 'cargo-deny'}，见 docs/development/validation.md", file=sys.stderr)
            failed.append(name)
            continue
        print(f"== {name}: {' '.join(command)}", flush=True)
        if subprocess.run(command, cwd=ROOT).returncode:
            failed.append(name)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
