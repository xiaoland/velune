#!/usr/bin/env python3
"""Select native build and acceptance jobs for a merge candidate."""

import json
import os
from pathlib import Path
import runpy
import subprocess
import sys


build = runpy.run_path(str(Path(__file__).with_name("build-support.py")))
PLATFORMS = ("macos", "ios", "android", "windows")
WORKFLOW_INPUTS = {
    ".github/workflows/pr-native-consumers.yml",
    "scripts/native-pr-inputs.py",
}
# These files run on the native job but do not contribute to the artifact.
ACCEPTANCE_INPUTS = {"macos": {"scripts/check-macos-composer.py"}}


def changed_paths(base):
    names = subprocess.check_output(
        ["git", "diff", "--name-only", "--no-renames", "-z", base, "HEAD", "--"],
    )
    return {os.fsdecode(name) for name in names.split(b"\0") if name}


def consumers(names):
    if names & WORKFLOW_INPUTS:
        return set(PLATFORMS)
    return {
        platform
        for platform in PLATFORMS
        if names.intersection(ACCEPTANCE_INPUTS.get(platform, ())) or any(
            (path == root or path.startswith(root + "/")) and build["is_build_input"](platform, path)
            for root in build["source_inputs"](platform)
            for path in names
        )
    }


def main(base):
    selected = consumers(changed_paths(base))
    apple = [platform for platform in ("macos", "ios") if platform in selected]
    print(f"apple={json.dumps(apple)}")
    for platform in ("android", "windows"):
        print(f"{platform}={str(platform in selected).lower()}")


if __name__ == "__main__":
    main(sys.argv[1])
