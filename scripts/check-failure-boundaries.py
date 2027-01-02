#!/usr/bin/env python3
"""Guard the typed-failure boundary.

Failure text classification is compatibility behavior for external agent or gateway
input only. Internal Rust failures must carry typed Failure/RuntimeFailureKind values
instead of re-interpreting message text.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

CLASSIFY = "classify_upstream_failure_text"
CODEX_CLASSIFY = "codex_failure_kind"
ALLOWED_CLASSIFY_BOUNDARIES = {
    # Definition and focused boundary tests.
    "packages/conversation/src/failure_text.rs",
    # External provider and gateway response input boundaries.
    "packages/gateway/src/runtime/failure.rs",
    "packages/ai-provider/src/acp_cli/acp.rs",
    # External agent transcript/event input boundaries.
    "packages/agent-runtime/src/activity/tail.rs",
    "packages/agent-runtime/src/projection/events.rs",
    "packages/agent-runtime/src/projection/history.rs",
    "packages/agent-runtime/src/history/failures.rs",
    "packages/agent-runtime/src/cohub/failures.rs",
    "packages/agent-runtime/src/native/claude/blocks.rs",
    "packages/agent-runtime/src/acp/prompt.rs",
}
ALLOWED_CODEX_BOUNDARIES = {
    "packages/conversation/src/failure_text.rs",
    "packages/agent-runtime/src/activity/tail.rs",
    "packages/agent-runtime/src/native/codex/projection.rs",
}

STATUS_TEXT_MATCH = re.compile(r'\.contains\(\s*"(?:401|403|429)"')

LEGACY_MANAGED_MODEL_LITERALS = [
    "provider is disabled",
    "model route is disabled",
    "model route has no available target",
]

# Credential canary prefixes may appear in tests, but production code must not
# grow a second scanner beside conversation::redact_credentials.
CREDENTIAL_SCANNER_PATTERNS = [
    re.compile(pattern)
    for pattern in [
        r"(?<![A-Za-z0-9])sk-",
        r"glpat-",
        r"ghp_",
        r"github_pat_",
        r"xox[baprs]-",
        r"AKIA",
    ]
]
CREDENTIAL_SCANNER_OWNER = "packages/conversation/src/failure_text.rs"


def is_test_path(path: Path) -> bool:
    return path.name.endswith("_tests.rs") or any(
        part in {"tests", "test"} or part.endswith("_tests") for part in path.parts
    )


def rust_files() -> list[Path]:
    return [
        path
        for package in (ROOT / "packages").iterdir()
        if package.is_dir()
        for path in package.rglob("*.rs")
        if "target" not in path.parts
    ]


def legacy_literal(line: str) -> str | None:
    for text in LEGACY_MANAGED_MODEL_LITERALS:
        if re.search(rf'["`]{re.escape(text)}["`]', line):
            return text
    return None


def helper_classification_violations() -> list[str]:
    found: list[str] = []
    for path in (ROOT / "packages/agent-runtime/resources").rglob("*.mjs"):
        relative = path.relative_to(ROOT).as_posix()
        for number, line in enumerate(path.read_text().splitlines(), 1):
            if re.search(r"failure\s*:\s*/", line):
                found.append(
                    f"{relative}:{number}: 外部 helper 不得用正则给 runtimeFailure 分类；请把原文传给登记的 Rust 边界"
                )
    return found


def violations() -> list[str]:
    found: list[str] = helper_classification_violations()
    for path in rust_files():
        relative = path.relative_to(ROOT).as_posix()
        is_test = is_test_path(path)
        production = path.read_text().split("#[cfg(test)]", 1)[0]
        if relative != CREDENTIAL_SCANNER_OWNER and not is_test:
            for number, line in enumerate(production.splitlines(), 1):
                if any(pattern.search(line) for pattern in CREDENTIAL_SCANNER_PATTERNS):
                    found.append(
                        f"{relative}:{number}: 凭据识别只能使用 conversation::redact_credentials，不能写第二套扫描规则"
                    )
        for number, line in enumerate(path.read_text().splitlines(), 1):
            if not is_test and STATUS_TEXT_MATCH.search(line):
                found.append(
                    f"{relative}:{number}: HTTP 状态必须使用结构化字段或带语境及完整边界的统一识别，不能裸 contains"
                )
            if CLASSIFY in line and relative not in ALLOWED_CLASSIFY_BOUNDARIES:
                found.append(
                    f"{relative}:{number}: 文字分类只能在登记的外部代理/网关输入边界使用"
                )
            if CODEX_CLASSIFY in line and relative not in ALLOWED_CODEX_BOUNDARIES:
                found.append(
                    f"{relative}:{number}: Codex 文本/结构混合分类只能在登记的外部输入边界使用"
                )
            if literal := legacy_literal(line):
                found.append(
                    f"{relative}:{number}: 停用/不可用原因必须走 ManagedModelUnavailableReason，"
                    f"不能恢复遗留字符串 {literal!r}"
                )
    return found


def main() -> int:
    found = violations()
    if found:
        print("失败原因边界检查未通过：", file=sys.stderr)
        for item in found:
            print(f"  {item}", file=sys.stderr)
        return 1
    print(
        "失败原因边界检查通过：文字分类仅限 "
        f"{len(ALLOWED_CLASSIFY_BOUNDARIES)} 个登记边界，Codex 入口已登记。"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
