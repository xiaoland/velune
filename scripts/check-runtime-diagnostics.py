#!/usr/bin/env python3
"""Check client-facing application invalid-operation messages."""
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCOPES = ["packages/application", "packages/application-api", "packages/bindings"]
INVALID = re.compile(r'\b(?:RuntimeError|Error|Failure)::(?:invalid|Invalid)\(\s*"([^"\n]+)"')
CLEAR_FAILURES = {
    "application owner initialization failed",
    "application paths must be absolute",
    "authentication is running",
    "cannot remove the global new-conversation input",
    "composer attachment does not exist",
    "composer creation identity changed",
    "composer input does not exist",
    "composer promotion requires a native identity",
    "composer promotion source must be a local draft",
    "configuration schema version is required",
    "conversation is not active",
    "handoff work must be handled by the application owner",
    "invalid model template identity",
    "invalid persisted runtime instance",
    "provider import selected no providers",
    "provider import source or target changed",
    "quota binding changed",
    "refusing unmanaged runtime catalog",
    "runtime is busy",
    "subscription binding changed",
}
TEST_FIXTURES = {
    ("packages/application/src/lib.rs", "local validation"),
    ("packages/application/src/local/execution_workers/tests.rs", "synthetic explicit rejection"),
    ("packages/application/src/local/follow_up/preparation_tests.rs", "target rejected the prompt"),
}


def failures():
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--", *SCOPES], cwd=ROOT, text=True
    ).split("\0")
    for filename in sorted(path for path in paths if path.endswith(".rs")):
        text = (ROOT / filename).read_text(encoding="utf-8")
        for match in INVALID.finditer(text):
            message = match[1]
            if (
                message.isascii()
                and message not in CLEAR_FAILURES
                and (filename, message) not in TEST_FIXTURES
            ):
                line = text.count("\n", 0, match.start()) + 1
                yield f"{filename}:{line}: {message}"


if __name__ == "__main__":
    problems = list(failures())
    for problem in problems:
        print(problem)
    print(f"{len(problems)} bare or unclear diagnostics")
    sys.exit(bool(problems))
