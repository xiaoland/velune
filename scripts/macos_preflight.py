"""Cheap macOS build checks that run before taking shared build capacity."""
import os
import subprocess
import sys
from pathlib import Path

MAX_ERROR_CHARS = 1200


def git_checkout(root):
    return (Path(root) / ".git").exists()


def swift_files(root):
    root = Path(root)
    if git_checkout(root):
        output = subprocess.check_output(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", "app/mac"],
            cwd=root)
        return sorted(os.fsdecode(name) for name in output.split(b"\0")
                      if name and os.fsdecode(name).endswith(".swift"))
    base = root / "app/mac"
    if not base.is_dir():
        return []
    return sorted(path.relative_to(root).as_posix() for path in base.rglob("*.swift") if path.is_file())


def truncate_output(text):
    text = "\n".join(line for line in text.splitlines() if line.strip())
    if len(text) <= MAX_ERROR_CHARS:
        return text
    return text[:MAX_ERROR_CHARS].rstrip() + "\n…"


def swift_parse_problem(root, environment=None):
    """Parse all macOS Swift inputs without type-checking them.

    This catches syntax and malformed-attribute failures for about 0.3–0.5s on
    the current tree.  It intentionally does not type-check: a full type-check
    would duplicate the real build rather than act as a cheap gate.
    """
    root = Path(root)
    files = swift_files(root)
    if not files:
        return None
    environment = dict(os.environ if environment is None else environment)
    command = ["xcrun", "swiftc", "-frontend", "-parse", *files]
    try:
        result = subprocess.run(command, cwd=root, env=environment, capture_output=True, text=True)
    except FileNotFoundError:
        return None
    if result.returncode == 0:
        return None
    detail = truncate_output((result.stderr or "") + (result.stdout or ""))
    if "unable to find utility" in detail:
        return None
    if detail:
        return f"Swift 语法预检失败（未占用构建锁）：\n{detail}"
    return f"Swift 语法预检失败（退出码 {result.returncode}，未占用构建锁）"


def problem(root, platform, environment=None):
    if platform != "macos" or sys.platform != "darwin":
        return None
    return swift_parse_problem(root, environment)
