#!/usr/bin/env python3
"""Keep native history mutations and operation eligibility in the history plan."""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
APPLICATION = ROOT / "packages/application/src"
PLANNING = APPLICATION / "local/editing/planning.rs"
FORK_PLANNING = PLANNING.parent / "planning"
EDITING = PLANNING.parent
RAW_MUTATION = re.compile(
    r"(?:\.\s*(?:branch_for_edit|begin_edit_branch|fork_through|fork_codex_from)"
    r"|\b(?:delete_pi_message|fork_pi_session)"
    r"|\bcohub::fork_conversation)\s*\("
)
RAW_REWIND = re.compile(r"\.\s*branch\s*\(")
LEGACY_ELIGIBILITY = re.compile(
    r"\b(?:EditingChoice|forkable_turn_users|forkable_snapshot|native_fork_message_id"
    r"|native_fork_message|codex_fork_point|translated_branch_context|ForkBoundary|BeforeTurn)\b"
    r"|\.\s*can_rewind\s*\("
)
RAW_RESULT_BOUNDARY = re.compile(
    r"\.\s*(?:execution_ends\s*\(|replay_through\b)"
    r"|\bCodexForkPoints::new\s*\("
    r"|\bexport_(?:pi|claude|codex)_context_through_turn\s*\("
)
FORK_ENTRY = re.compile(r"(?<!\.)\bpi_entry\s*\(|[\"']cohub-user:")


def violations(path: Path, source: str) -> list[str]:
    if path == PLANNING or FORK_PLANNING in path.parents:
        return []
    patterns = [RAW_MUTATION, LEGACY_ELIGIBILITY, RAW_RESULT_BOUNDARY]
    # The existing working-changes branch query is a Git read.
    if path != APPLICATION / "local/working_changes.rs":
        patterns.append(RAW_REWIND)
    if path in {EDITING / "fork.rs", EDITING / "translation.rs", EDITING / "fork/copy.rs"}:
        patterns.append(FORK_ENTRY)
    return [
        f"{path.relative_to(ROOT)}:{source.count(chr(10), 0, match.start()) + 1}: "
        "原生历史操作必须通过 HistoryOperationPlan"
        for pattern in patterns
        for match in pattern.finditer(source)
    ]


def self_test() -> None:
    for source in (
        'native.fork_through(id)?;',
        'native.fork_codex_from(source, cwd, runtime, through)?;',
        'history::fork_pi_session(config, path, boundary)?;',
        'cohub::fork_conversation(config, runtime, native, turn, title)?;',
        'let end = snapshot.execution_ends();',
        'record.replay_through.is_some()',
        'CodexForkPoints::new(snapshot).through(id)',
        'history::export_pi_context_through_turn(config, path, user, through)?;',
        'let entry = pi_entry(message_id);',
        'id.strip_prefix("cohub-user:")',
        'fn native_fork_message_id() {}',
        'let boundary = ForkBoundary::BeforeTurn(id);',
    ):
        assert violations(EDITING / "fork.rs", source), source
        assert not violations(FORK_PLANNING / "fork_plan.rs", source), source


def main() -> int:
    self_test()
    failures = []
    for path in APPLICATION.rglob("*.rs"):
        if (
            path.name.endswith("_tests.rs")
            or any(part in {"tests", "test"} or part.endswith("_tests") for part in path.parts)
            or path.name == "tests.rs"
        ):
            continue
        failures.extend(violations(path, path.read_text()))
    if failures:
        print("\n".join(failures), file=sys.stderr)
        return 1
    print("历史操作计划边界检查通过")
    return 0


if __name__ == "__main__":
    sys.exit(main())
