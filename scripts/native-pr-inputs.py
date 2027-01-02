#!/usr/bin/env python3

import json
import os
import subprocess
import sys

from build_inputs import is_build_input, source_inputs

PLATFORMS = ("macos", "ios", "android", "windows")
WORKFLOW_INPUTS = {
    ".github/workflows/pr-native-consumers.yml",
    "scripts/native-pr-inputs.py",
}
ACCEPTANCE_INPUTS = {"macos": {
    "scripts/check-macos-composer.py",
    "scripts/check-macos-session-control.py",
    "scripts/macos_session_control.py",
    "scripts/macos_remote_delivery.py",
    "scripts/macos-session-control-fixture.py",
    "scripts/macos-session-control-ui.swift",
    "scripts/check-deepseek-native-lock.py",
    "scripts/workspace-apng.py",
}}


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
            (path == root or path.startswith(root + "/")) and is_build_input(platform, path)
            for root in source_inputs(platform)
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
