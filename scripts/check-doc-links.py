#!/usr/bin/env python3
"""Check relative inline links against tracked files, including Markdown heading anchors."""
import re
import subprocess
import sys
from functools import cache
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]


@cache
def anchors(path):
    result = set()
    for line in path.read_text(encoding="utf-8").splitlines():
        if match := re.match(r"^#{1,6}\s+(.+)", line):
            base = re.sub(r"[^\w -]", "", match[1].strip().lower()).replace(" ", "-")
            slug = base
            n = 0
            while slug in result:
                n += 1
                slug = f"{base}-{n}"
            result.add(slug)
    return result


def broken_links():
    paths = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT, text=True).split("\0")
    files = {ROOT / path for path in paths if path and (ROOT / path).is_file()}
    directories = {parent for file in files for parent in file.parents if parent.is_relative_to(ROOT)}
    targets = files | directories
    for file in sorted(files):
        relative = file.relative_to(ROOT)
        if file.suffix != ".md" or {"licenses", "third-party"}.intersection(relative.as_posix().lower().split("/")):
            continue
        for number, line in enumerate(file.read_text(encoding="utf-8").splitlines(), 1):
            for link in re.findall(r"\]\(([^)\s]+)\)", line):
                url = urlsplit(link)
                if url.scheme or url.path.startswith("/") or url.netloc:
                    continue
                target = (file.parent / unquote(url.path)).resolve() if url.path else file
                if target not in targets or (
                    url.fragment and target.suffix == ".md" and unquote(url.fragment) not in anchors(target)
                ):
                    yield f"{relative}:{number}: {link}"


if __name__ == "__main__":
    errors = list(broken_links())
    if errors:
        sys.exit("\n".join(errors))
