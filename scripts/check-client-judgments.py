#!/usr/bin/env python3
"""Stop clients from adding rules that belong to the Rust core or to a shared component.

Clients may display core conclusions. Interpreting a failure code or combining
the raw run state creates a second copy of a rule. Existing copies are listed in
client-judgments.json, which may only shrink.
"""

import json
import re
import sys
import unittest
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE = Path(__file__).with_name("client-judgments.json")
SOURCES = {
    "app/mac": ".swift",
    "app/ios/Sources": ".swift",
    "app/android/app/src/main": ".kt",
}
SKIPPED_DIRECTORIES = {"Checks", "Debug", "Generated", "build"}
RULES = {
    "read-watermark": re.compile(
        r"\b(?:listedActivityUnixMs|listedActivity|updatedAtUnixMs)\s*(?:==|!=|<=|>=|<|>)\s*[\w?.]*(?:displayedActivityUnixMs|displayedContentVersion)\b"
        r"|\b(?:displayedActivityUnixMs|displayedContentVersion)\s*(?:==|!=|<=|>=|<|>)\s*[\w?.]*(?:listedActivityUnixMs|listedActivity|updatedAtUnixMs)\b"
        r"|\bwaitForAlignedList\b"
    ),
    # Clients have display enums named phase, so phase counts only against a string.
    "failure-code": re.compile(
        r"""\b(?:code|phase)\)?\??\s*(?:==|!=)\s*"
        |\bcode\??\.(?:hasPrefix|startsWith)\(
        |\.contains\(\s*(?:[\w?]+\.)*code\b
        |\bcode\s+!?in\s+(?:setOf|listOf)\b
        |\bswitch\s+(?:[\w?]+\.)*code\s*\{
        |\bwhen\s*\(\s*(?:[\w?]+\.)*code\s*\)""",
        re.VERBOSE,
    ),
    "run-state": re.compile(
        r"\brunState\)?\s*(?:==|!=|!?in\b)|\bswitch\s+(?:[\w?]+\.)*runState\b|\bwhen\s*\(\s*(?:[\w?]+\.)*runState\b"
    ),
    # Catalog observation DTOs may be displayed, never replaced with local freshness policy.
    "model-catalog-policy": re.compile(
        r"\b(?:runtimeModelsFor|refreshRuntimeModels|runtimeModels)\s*\("
        r"|\b(?:modelCatalogTtl|modelCatalogExpiry|catalogFreshness|catalogRetryDelay|refreshWatch)\b"
        r"|\b(?:modelCatalog|catalog)(?:TTL|ExpiresAt|ExpiresAfter|RetryInterval|FreshUntil)\b"
        r"|\b(?:ComposerCatalog|RuntimeModelRefreshFailure)\b"
    ),
    # Window capacity is supplied by the core; clients may only format its value.
    "model-context-window": re.compile(
        r"\b(?:contextWindow|contextCapacity|modelWindow|modelContextWindow)\s*(?:\?\?|\?:)\s*[\d_]"
        r"|\b(?:contextWindow|contextCapacity|modelWindow|modelContextWindow)\s*=\s*[\d_]"
        r"|\b(?:contextWindow|contextCapacity|modelWindow|modelContextWindow)\s*[:=]\s*(?:if|when|switch)\b"
        r"|\b(?:contextWindowForModel|modelContextWindowFor|inferContextWindow|guessContextWindow)\b"
    ),
    "model-catalog-send-gate": re.compile(
        r"(?:canSend|canSubmit|canStart|canQueue|canSave|executionReady)\s*[:=].*"
        r"(?:catalogFailure|modelCatalogFailure|loadingModelCatalog|catalog\.loading|catalog\.isLoading|catalog\.runtimeAvailable)"
    ),
    "problem-legacy-interface": re.compile(
        r"\b(?:DiagnosticProblem|ProblemSignature|resolveProblems|dismissProblems|beginSynchronous|beforeSynchronousOperation)\b"
        r"|\b(?:binding|telemetry)\s*\.\s*(?:recordProblem|problems)\s*\("
        r"|\.\s*(?:recordProblem|problems)\s*\(\s*scope\s*:"
    ),
    "problem-local-reducer": re.compile(
        r"\b(?:problem|record|entry|item)\.(?:count|occurrences)\s*(?:\+=|\+\+|=\s*[^=])"
        r"|\b(?:problem|record|entry|item)\.(?:recoveredAt|resolvedAt|endedAtUnixMs|status)\s*=(?!=)"
        r"|\b(?:problemSignature|problemSignatures|dismissedProblemIDs|dismissedProblemIds|recoveredActivityKeys|resolvedActivityKeys)\b"
        r"|\b(?:items|problems|records)\.(?:firstIndex|firstOrNull|indexOfFirst)\s*\{[^}]*\.signature\b(?:\s*==\s*signature\b)?"
        r"|\.signature\s*==\s*signature\b"
    ),
    "problem-log-blocking": re.compile(
        r"\bDispatch(?:Semaphore|Group)\s*\("
        r"|\.\s*(?:wait|sync)\s*(?:\(|\{)"
    ),
    "hover-tracking": re.compile(r"\bNSTrackingArea\("),
    "appkit-table-border-collapse": re.compile(r"\bcollapsesBorders\s*=\s*true\b"),
}
ADVICE = {
    "read-watermark": "客户端报告实际展示的内容，水位和未读投影由核心决定。",
    "failure-code": "让核心在结果里给出分类或可用操作，客户端按类型显示。",
    "run-state": "改读核心给出的活动事实或 actions，缺结论时在核心补字段。",
    "model-catalog-policy": "使用宿主 runtimeModelObservation 及 RuntimeModels 通知；新鲜度与失败结算由 Rust 决定。",
    "model-context-window": "模型窗口由 Rust 核心提供；客户端只格式化 contextWindow。",
    "model-catalog-send-gate": "目录未知或失败不限制提交；使用核心 NextTurn.canStart。",
    "problem-legacy-interface": "使用核心 ProblemRecord、beginProblemAttempt、applyProblemEvent 与 problemRecords。",
    "problem-local-reducer": "计数、合并、恢复和关闭由核心归约器给出；客户端只安装已提交快照。",
    "problem-log-blocking": "问题日志不得阻塞调用线程；同步结果直接入队，异步操作挂起等待起始水位。",
    "hover-tracking": "改用 HoverTracking。自行重建监听区会在滚动时丢失离开事件，留下 hover 状态。",
    "appkit-table-border-collapse": "不要打开 AppKit 表格边框合并；合并算法会把相邻普通 NSTextBlock 当作表格块。每个单元格只画自己拥有的边。",
}


def find(source):
    """Yield (rule, line) for each judgment in one source text."""
    for number, line in enumerate(source.splitlines(), 1):
        code = line.split("//", 1)[0]
        for rule, pattern in RULES.items():
            for _ in pattern.finditer(code):
                yield rule, number


def scan(root):
    found = {}
    for directory, suffix in SOURCES.items():
        files = [
            path for path in sorted((root / directory).rglob(f"*{suffix}"))
            if not SKIPPED_DIRECTORIES & set(path.relative_to(root / directory).parts)
        ]
        if not files:
            sys.exit(f"{directory} 下没有找到 {suffix} 源码，请检查目录。")
        for path in files:
            for rule, line in find(path.read_text(encoding="utf-8")):
                if rule == "problem-local-reducer" and not (
                    "problem" in path.name.lower() or "problems" in (part.lower() for part in path.parts)
                ):
                    continue
                if rule == "problem-log-blocking" and path.name not in {"ProblemStore.swift", "DeviceProblemLog.swift"}:
                    continue
                found.setdefault((rule, path.relative_to(root).as_posix()), []).append(line)
    return found


def compare(found, baseline):
    allowed = {(rule, name): count for rule, files in baseline.items() for name, count in files.items()}
    errors = []
    for key in sorted(found.keys() | allowed.keys()):
        rule, name = key
        lines, limit = found.get(key, []), allowed.get(key, 0)
        if len(lines) > limit:
            places = "、".join(map(str, lines))
            errors.append(f"{name} 的 {rule} 有 {len(lines)} 处，登记 {limit} 处（行 {places}）。{ADVICE[rule]}")
        elif len(lines) < limit:
            errors.append(f"{name} 的 {rule} 已减到 {len(lines)} 处，请把 {BASELINE.name} 里的 {limit} 同步改小。")
    return errors


class JudgmentTests(unittest.TestCase):
    def rules(self, source):
        return Counter(rule for rule, _ in find(source))

    def test_client_cannot_gate_read_on_list_activity(self):
        for source in (
            "listed.updatedAtUnixMs == displayedRead.displayedActivityUnixMs",
            "listedActivityUnixMs == displayedActivityUnixMs",
            "displayedActivityUnixMs != listed.updatedAtUnixMs",
            "case waitForAlignedList",
        ):
            self.assertEqual(self.rules(source), {"read-watermark": 1})
        self.assertFalse(self.rules("displayedContentVersion != nil"))

    def test_client_cannot_supply_a_context_window_when_core_has_none(self):
        for source in ("usage.contextWindow ?? 200_000", "usage.contextWindow = 200000",
                       "val contextWindow = if (model.startsWith(\"claude\")) 200000 else 1000000",
                       "func inferContextWindow(model: String) -> UInt64"):
            self.assertEqual(self.rules(source)["model-context-window"], 1, source)
        self.assertEqual(self.rules("let window = usage.contextWindow")["model-context-window"], 0)

    def test_client_reading_failure_codes_is_found(self):
        for source in (
            'if problem.code == "message_delivery_accepted" {',
            'failure.code != "read_state_conflict"',
            '(this as? Diagnostic)?.code == "history_read_pending"',
            'problem.code?.hasPrefix("cohub_capabilities_") == true',
            '["unavailable", "timeout"].contains(code)',
            "switch failure.code {",
            "fun block(code: String?) = when (code) {",
        ):
            self.assertEqual(self.rules(source), {"failure-code": 1}, source)

    def test_client_combining_run_state_is_found(self):
        self.assertEqual(self.rules("snapshot?.runState == .running || snapshot?.runState == .stopping"), {"run-state": 2})
        self.assertEqual(self.rules("when (state.runState) {"), {"run-state": 1})

    def test_model_catalog_is_owned_by_host(self):
        self.assertEqual(self.rules("app.runtimeModelsFor(runtimeId: id)"), {"model-catalog-policy": 1})
        self.assertEqual(self.rules("val modelCatalogTtl = 120_000"), {"model-catalog-policy": 1})
        self.assertEqual(self.rules("val canSend = next.canStart && !loadingModelCatalog"), {"model-catalog-send-gate": 1})
        self.assertFalse(self.rules("let caption = observation.lastGood?.models"))
        self.assertFalse(self.rules("let canSend = next.canStart"))

    def test_legacy_problem_reducer_is_found(self):
        for source in ("val old: DiagnosticProblem", "data class ProblemSignature", "binding.recordProblem(scope, old)",
                       "binding.resolveProblems(scope, ids)", "binding.dismissProblems(scope, ids)",
                       "owner.recordProblem(scope: scope, problem: old)", "owner.problems(scope: scope)"):
            self.assertEqual(self.rules(source), {"problem-legacy-interface": 1})
        self.assertFalse(self.rules("binding.applyProblemEvent(scope, event)"))
        self.assertFalse(self.rules("binding.problemRecords(scope)"))

    def test_client_problem_lifecycle_is_owned_by_core(self):
        for source in (
            "problem.count += 1",
            "record.occurrences++",
            "problem.recoveredAt = .now",
            "record.status = .recovered",
            "let problemSignature = detail",
            "items.firstIndex { $0.signature == signature }",
            "if recoveredActivityKeys.contains(key) {}",
            "if item.signature == signature {}",
        ):
            self.assertEqual(self.rules(source), {"problem-local-reducer": 1}, source)
        for source in ("Text(problem.count)", "record.status == .open", "let count = record.occurrences",
                       "problem.recoveredAt != nil", "binding.beginProblemAttempt(scope: scope)"):
            self.assertFalse(self.rules(source), source)

    def test_problem_journal_cannot_block_its_caller(self):
        for source in ("let ready = DispatchSemaphore(value: 0)", "ready.wait()",
                       "queue.sync { work() }", "queue.sync(execute: work)", "let group = DispatchGroup()"):
            self.assertEqual(self.rules(source), {"problem-log-blocking": 1}, source)
        for source in ("ProblemStore.shared.beginSynchronous()", "ProblemWork.beforeSynchronousOperation(transport: transport)"):
            self.assertEqual(self.rules(source), {"problem-legacy-interface": 1}, source)
        for source in ("queue.async { work() }", "await withCheckedContinuation { continuation in", "await task.value"):
            self.assertFalse(self.rules(source), source)

    def test_private_hover_tracking_is_found(self):
        self.assertEqual(self.rules("let area = NSTrackingArea(rect: .zero, options: options, owner: self)"), {"hover-tracking": 1})
        self.assertFalse(self.rules("private lazy var hover = HoverTracking(self) { _ in }"))

    def test_appkit_table_border_collapse_is_found(self):
        self.assertEqual(self.rules("table.collapsesBorders = true"), {"appkit-table-border-collapse": 1})
        self.assertFalse(self.rules("table.collapsesBorders = false"))
        self.assertFalse(self.rules("// table.collapsesBorders = true"))

    def test_displaying_core_facts_is_allowed(self):
        for source in ("if activity.running {", "Text(problem.code)", '// code == "old"', "if snapshot.actions.canCancel {",
                       "switch pairing.phase {", "for code in UInt16(0)...127 {"):
            self.assertFalse(self.rules(source), source)

    def test_baseline_only_shrinks(self):
        key = ("run-state", "a.swift")
        self.assertFalse(compare({key: [3]}, {"run-state": {"a.swift": 1}}))
        self.assertIn("登记 1 处", compare({key: [3, 9]}, {"run-state": {"a.swift": 1}})[0])
        self.assertIn("改小", compare({}, {"run-state": {"a.swift": 1}})[0])


def main():
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(JudgmentTests)
    if not unittest.TextTestRunner(verbosity=0).run(suite).wasSuccessful():
        sys.exit(1)
    found = scan(ROOT)
    errors = compare(found, json.loads(BASELINE.read_text(encoding="utf-8")))
    if errors:
        sys.exit("\n".join(errors))
    print(f"客户端判断检查通过，仍有 {sum(map(len, found.values()))} 处登记待移入核心。")


if __name__ == "__main__":
    main()
