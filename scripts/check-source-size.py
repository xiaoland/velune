#!/usr/bin/env python3
"""Check authored source files and Rust function bodies, including tests."""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MAX_FILE_LINES = 800
MAX_FUNCTION_LINES = 300
SOURCE_EXTENSIONS = {
    ".c", ".cc", ".cpp", ".cs", ".css", ".go", ".h", ".html", ".java", ".js",
    ".jsx", ".kt", ".kts", ".m", ".mjs", ".mm", ".mts", ".ps1", ".py", ".rb",
    ".rs", ".sh", ".sql", ".swift", ".tla", ".ts", ".tsx", ".xaml",
}
RUST_FUNCTIONS = """id: rust-functions
language: Rust
rule:
  kind: function_item
"""


def source_files():
    files = subprocess.check_output(
        ["git", "ls-files", "-co", "--exclude-standard", "-z"], cwd=ROOT,
    )
    for name in sorted(set(files.decode().split("\0"))):
        if not name or name.startswith("third-party/") or name == "app/mac/Assets/Artifacts/mermaid.min.js":
            continue
        path = ROOT / name
        if path.is_symlink() or not path.is_file():
            continue
        if path.suffix.lower() in SOURCE_EXTENSIONS or path.name == "Dockerfile":
            yield path
        elif not path.suffix:
            with path.open("rb") as source:
                if source.read(2) == b"#!":
                    yield path


def rust_functions(paths):
    # Explicit inputs keep the parser and the file check on the same checkout.
    for start in range(0, len(paths), 100):
        command = [
            "ast-grep", "scan", "--inline-rules", RUST_FUNCTIONS, "--json=stream", "--",
            *paths[start:start + 100],
        ]
        for line in subprocess.check_output(command, cwd=ROOT).splitlines():
            match = json.loads(line)
            span = match["range"]
            first = span["start"]["line"] + 1
            last = span["end"]["line"] + 1
            name = re.search(r"\bfn\s+((?:r#)?\w+)", match["text"])
            yield match["file"], first, name[1] if name else "fn", last - first + 1


def main():
    files = list(source_files())
    errors = []
    rust = []
    for path in files:
        name = path.relative_to(ROOT).as_posix()
        if path.suffix == ".rs":
            rust.append(name)
        lines = len(path.read_bytes().splitlines())
        if lines > MAX_FILE_LINES:
            errors.append(f"{name} 共 {lines} 行，文件上限为 {MAX_FILE_LINES} 行")

    functions = 0
    for name, first, function, lines in rust_functions(rust):
        functions += 1
        if lines > MAX_FUNCTION_LINES:
            errors.append(f"{name}:{first} 的 {function} 共 {lines} 行，函数上限为 {MAX_FUNCTION_LINES} 行")
    if not functions:
        sys.exit("没有识别到 Rust 函数，请检查源码目录和 ast-grep 安装。")
    print(f"已检查 {len(files)} 个源码文件和 {functions} 个 Rust 函数，{len(errors)} 项超限。")
    if errors:
        sys.exit("\n".join(sorted(errors)))


if __name__ == "__main__":
    try:
        main()
    except FileNotFoundError as error:
        sys.exit(f"无法读取文件或运行命令 {error.filename}。检查需要 Git 和 ast-grep。")
