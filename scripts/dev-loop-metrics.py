#!/usr/bin/env python3

from __future__ import annotations

import argparse
import collections
import datetime as dt
import glob
import json
import os
import re
import subprocess
import sys
from pathlib import Path

COMMAND_CLASSES = [
    ("build", r"svc run (build|package|assemble|reinstall|start)|xcodebuild(?! test)|gradlew|build-(macos|ios|android)|swift build|cargo (build|rustc)|devicectl .*install|adb .*install"),
    ("test", r"cargo (test|nextest)|pytest|svc run (acceptance|check)|swift test|xcodebuild test|unittest|scripts/check-|connectedAndroidTest|test(Debug|Release)UnitTest|acceptance"),
    ("check", r"cargo (check|clippy|fmt)|ruff|lint|git diff --check|swiftc -typecheck"),
    ("device", r"\badb\b|devicectl|agent-device|agent-desktop|simctl|screencapture|ios-deploy"),
    ("wait", r"^\s*sleep\b|\bsleep \d|until |--follow|wait_any"),
    ("git", r"^\s*git |&& git |; git "),
    ("script", r"\bpython3?\b|\bnode\b|swift -e|osascript"),
    ("read", r"\b(rg|sed -n|cat|nl|head|tail|ls|find|grep|wc|jq|less|stat|du)\b"),
]
STEP_CLASSES = ["read", "edit", "build", "test", "check", "device", "script", "git", "poll", "wait", "subagent", "ask_user", "other"]
REWORK_HINT = re.compile(r"还是|仍然|依然|没有解决|没解决|不对|又出现|没生效|没有生效|still (broken|there|happen)|doesn't work|not fixed")
LIMIT_RESET = "usage limit has reset"


def classify_command(text: str) -> str:
    for name, pattern in COMMAND_CLASSES:
        if re.search(pattern, text):
            return name
    return "other"


def parse_ts(value: str) -> float:
    return dt.datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp()


def period_of(ts: float, by: str) -> str:
    day = dt.datetime.fromtimestamp(ts)
    if by == "day":
        return day.strftime("%Y-%m-%d")
    year, week, _ = day.isocalendar()
    return f"{year}-W{week:02d}"


def quantile(values, q):
    values = sorted(values)
    if not values:
        return None
    return values[min(len(values) - 1, int(q * len(values)))]


class Request:

    def __init__(self, source, session, role, start, prompt):
        self.source, self.session, self.role, self.start = source, session, role, start
        self.prompt = prompt[:200]
        self.end = start
        self.model_calls = 0
        self.contexts = []
        self.output_tokens = 0
        self.step_count = collections.Counter()
        self.model_seconds = collections.Counter()
        self.tool_seconds = collections.Counter()

    def as_record(self):
        return {
            "source": self.source, "session": self.session, "role": self.role,
            "start": dt.datetime.fromtimestamp(self.start).isoformat(timespec="seconds"),
            "lead_seconds": round(self.end - self.start, 1), "model_calls": self.model_calls,
            "context_p50": quantile(self.contexts, 0.5), "output_tokens": self.output_tokens,
            "steps": dict(self.step_count), "model_seconds": {k: round(v, 1) for k, v in self.model_seconds.items()},
            "tool_seconds": {k: round(v, 1) for k, v in self.tool_seconds.items()},
            "rework_hint": bool(REWORK_HINT.search(self.prompt)), "prompt": self.prompt,
        }



CODEX_CMD = re.compile(r"\bcmd\\?\"?\s*:\s*(?:`([^`]*)`|\\?\"((?:[^\"\\]|\\.)*)|'([^']*)')")
CODEX_SESSION_REF = re.compile(r"session_id\\?\"?\s*:\s*(\d+)")


def codex_step_class(name: str, body: str, sessions: dict) -> tuple[str, list[str]]:
    if name in ("wait", "sleep"):
        return "wait", []
    if name in ("spawn_agent", "wait_agent", "send_message", "followup_task", "list_agents", "close_agent"):
        return "subagent", []
    if name.startswith("request_user_input"):
        return "ask_user", []
    commands = [a or b or c for a, b, c in CODEX_CMD.findall(body)]
    if "apply_patch" in body:
        return "edit", commands
    if commands:
        return classify_command(" ; ".join(commands)), commands
    polled = [sessions.get(ref) for ref in CODEX_SESSION_REF.findall(body)]
    if polled:
        return "poll", []
    return "other", []


def read_codex(path: str, cwd_match, workers: set, since: float, until: float):
    meta, requests, current, pending, sessions = None, [], None, {}, {}
    try:
        handle = open(path, encoding="utf-8", errors="replace")
    except OSError:
        return []
    with handle:
        for line in handle:
            try:
                item = json.loads(line)
            except ValueError:
                continue
            kind, payload = item.get("type"), item.get("payload") or {}
            ptype, stamp = payload.get("type"), item.get("timestamp")
            if kind == "session_meta":
                meta = payload
                if not cwd_match(meta.get("cwd") or ""):
                    return []
                continue
            if meta is None or not stamp:
                continue
            now = parse_ts(stamp)
            if ptype == "task_started":
                role = "worker" if meta.get("id") in workers else ("subagent" if meta.get("thread_source") not in (None, "user") else "direct")
                current = Request("codex", meta.get("id"), role, now, "")
                current.last = now
                requests.append(current)
            elif current is None:
                continue
            elif ptype in ("task_complete", "turn_aborted"):
                current.end = now
                current = None
            elif ptype == "item_completed":
                message = payload.get("item") or {}
                if message.get("type") == "UserMessage" and not current.prompt:
                    current.prompt = "".join(c.get("text", "") for c in message.get("content", []) if isinstance(c, dict))[:200]
            elif kind == "token_usage_record":
                usage = payload.get("usage") or {}
                current.model_calls += 1
                current.contexts.append(usage.get("input_tokens", 0))
                current.output_tokens += usage.get("output_tokens", 0)
            elif ptype in ("custom_tool_call", "function_call"):
                body = payload.get("input") or payload.get("arguments") or ""
                step, commands = codex_step_class(payload.get("name") or "", body, sessions)
                gap = now - current.last
                if 0 <= gap < 3600:
                    current.model_seconds[step] += gap
                current.step_count[step] += 1
                pending[payload.get("call_id")] = (step, now, current, commands)
            elif ptype in ("custom_tool_call_output", "function_call_output"):
                entry = pending.pop(payload.get("call_id"), None)
                if not entry:
                    continue
                step, started, owner, commands = entry
                if 0 <= now - started < 7200:
                    owner.tool_seconds[step] += now - started
                owner.last = max(owner.last, now)
                if commands:
                    for ref in CODEX_SESSION_REF.findall(json.dumps(payload.get("output"))):
                        sessions.setdefault(ref, commands[0])
    return [r for r in requests if r.end > r.start and since <= r.start < until]



def claude_step_class(name: str, tool_input: dict) -> str:
    if name in ("Read", "Grep", "Glob") or name.endswith(("read_local_file", "search_local_files", "list_local_dir")):
        return "read"
    if name in ("Edit", "Write", "NotebookEdit") or name.endswith(("edit_local_file", "write_local_file")):
        return "edit"
    if name in ("Agent", "Task", "SendMessage", "TaskOutput") or "acp" in name:
        return "subagent"
    if name == "AskUserQuestion":
        return "ask_user"
    if name in ("Monitor", "ScheduleWakeup") or name.endswith("command_job"):
        return "wait"
    command = tool_input.get("command") if isinstance(tool_input, dict) else None
    if isinstance(command, str):
        return classify_command(command)
    return "other"


def message_text(content) -> str | None:
    if isinstance(content, str):
        return content
    if isinstance(content, list) and content and all(isinstance(c, dict) and c.get("type") == "text" for c in content):
        return " ".join(c["text"] for c in content)
    return None


def read_claude(path: str, cwd_match, since: float, until: float):
    requests, stalls = [], []
    current, last_assistant, seen_calls, pending = None, None, set(), {}
    with open(path, encoding="utf-8", errors="replace") as handle:
        for line in handle:
            try:
                item = json.loads(line)
            except ValueError:
                continue
            kind, stamp = item.get("type"), item.get("timestamp")
            if not stamp or item.get("isSidechain"):
                continue
            now = parse_ts(stamp)
            if kind == "queue-operation" and LIMIT_RESET in str(item.get("content", "")):
                if last_assistant and now - last_assistant < 86400:
                    stalls.append((last_assistant, now))
                continue
            if kind == "user":
                if not cwd_match(item.get("cwd") or ""):
                    continue
                message = item.get("message") or {}
                content = message.get("content")
                if isinstance(content, list):
                    for block in content:
                        if isinstance(block, dict) and block.get("type") == "tool_result":
                            entry = pending.pop(block.get("tool_use_id"), None)
                            if entry and current is entry[2] and 0 <= now - entry[1] < 7200:
                                current.tool_seconds[entry[0]] += now - entry[1]
                                current.last = max(current.last, now)
                human = (item.get("origin") or {}).get("kind") == "human" or item.get("turnOrigin") == "human"
                text = message_text(content)
                if human and not item.get("isMeta") and text and LIMIT_RESET not in text:
                    current = Request("claude", item.get("sessionId"), "orchestrator", now, text)
                    current.last = now
                    requests.append(current)
            elif kind == "assistant" and current is not None:
                message = item.get("message") or {}
                last_assistant = now
                current.end = now
                if message.get("id") not in seen_calls:
                    seen_calls.add(message.get("id"))
                    usage = message.get("usage") or {}
                    current.model_calls += 1
                    current.contexts.append(usage.get("input_tokens", 0) + usage.get("cache_read_input_tokens", 0) + usage.get("cache_creation_input_tokens", 0))
                    current.output_tokens += usage.get("output_tokens", 0)
                for block in message.get("content") or []:
                    if isinstance(block, dict) and block.get("type") == "tool_use":
                        step = claude_step_class(block.get("name", ""), block.get("input") or {})
                        gap = now - current.last
                        if 0 <= gap < 3600:
                            current.model_seconds[step] += gap
                        current.step_count[step] += 1
                        current.last = now
                        pending[block.get("id")] = (step, now, current)
    requests = [r for r in requests if since <= r.start < until]
    stalls = [s for s in stalls if since <= s[0] < until]
    return requests, stalls



CODE_FILE = re.compile(r"\.(rs|swift|kt|kts|py|cs|ts|js|mjs|c|h|sh)$")


def git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], capture_output=True, text=True, check=False).stdout


def removed_line_ages(repo: str, commit: str, committed: int) -> list[float]:
    ranges = collections.defaultdict(list)
    path = None
    for line in git(repo, "diff", "-U0", "--no-renames", f"{commit}^", commit).splitlines():
        if line.startswith("--- "):
            path = line[6:] if line.startswith("--- a/") and CODE_FILE.search(line) else None
        elif line.startswith("@@") and path:
            match = re.match(r"@@ -(\d+)(?:,(\d+))?", line)
            start, count = int(match.group(1)), int(match.group(2) or 1)
            if count:
                ranges[path] += ["-L", f"{start},+{count}"]
    ages = []
    for path, spans in ranges.items():
        blame = git(repo, "blame", "--line-porcelain", *spans, f"{commit}^", "--", path)
        ages += [(committed - int(t)) / 86400 for t in re.findall(r"^committer-time (\d+)$", blame, re.M)]
    return ages


def read_git(repo: str, rev: str, since: float, until: float, by: str, blame_limit: int):
    log = git(repo, "log", "--no-merges", f"--since={dt.datetime.fromtimestamp(since).isoformat()}", f"--until={dt.datetime.fromtimestamp(until).isoformat()}", "--format=%H%x09%ct%x09%s", rev)
    periods = collections.defaultdict(lambda: {"commits": 0, "types": collections.Counter(), "fix_ages": [], "fix_sampled": 0})
    fixes = collections.defaultdict(list)
    for line in log.splitlines():
        commit, stamp, subject = line.split("\t", 2)
        bucket = periods[period_of(int(stamp), by)]
        bucket["commits"] += 1
        kind = re.match(r"^([a-z]+)", subject)
        bucket["types"][kind.group(1) if kind else "other"] += 1
        if subject.startswith("fix"):
            fixes[period_of(int(stamp), by)].append((commit, int(stamp)))
    for period, commits in fixes.items():
        step = max(1, len(commits) // blame_limit) if blame_limit else len(commits) + 1
        for commit, stamp in commits[::step][:blame_limit]:
            periods[period]["fix_ages"] += removed_line_ages(repo, commit, stamp)
            periods[period]["fix_sampled"] += 1
    return periods



def summarize(requests, stalls, git_periods, by):
    report = collections.OrderedDict()
    grouped = collections.defaultdict(list)
    for request in requests:
        grouped[(period_of(request.start, by), request.source, request.role)].append(request)
    for period in sorted({key[0] for key in grouped} | set(git_periods)):
        rows = []
        for (p, source, role), items in sorted(grouped.items()):
            if p != period:
                continue
            total = sum(r.end - r.start for r in items) or 1
            model = collections.Counter()
            steps = collections.Counter()
            for r in items:
                model.update(r.model_seconds)
                steps.update(r.step_count)
            all_steps = sum(steps.values()) or 1
            rows.append({
                "source": source, "role": role, "requests": len(items), "hours": round(total / 3600, 1),
                "lead_minutes_p50": round(quantile([r.end - r.start for r in items], 0.5) / 60, 1),
                "lead_minutes_p90": round(quantile([r.end - r.start for r in items], 0.9) / 60, 1),
                "model_calls_p50": quantile([r.model_calls for r in items], 0.5),
                "context_p50": quantile([c for r in items for c in r.contexts], 0.5),
                "tool_share": round(sum(sum(r.tool_seconds.values()) for r in items) / total, 3),
                "step_share": {k: round(steps[k] / all_steps, 3) for k in STEP_CLASSES if steps[k]},
                "model_share": {k: round(model[k] / total, 3) for k in STEP_CLASSES if model[k]},
                "rework_hints": sum(1 for r in items if REWORK_HINT.search(r.prompt)),
            })
        stalled = [b - a for a, b in stalls if period_of(a, by) == period]
        g = git_periods.get(period)
        rework = None
        if g:
            ages = g["fix_ages"]
            rework = {
                "commits": g["commits"], "fix": g["types"]["fix"], "feat": g["types"]["feat"],
                "fix_sampled": g["fix_sampled"], "removed_lines": len(ages),
                "fresh_3d": round(sum(a < 3 for a in ages) / len(ages), 3) if ages else None,
                "fresh_7d": round(sum(a < 7 for a in ages) / len(ages), 3) if ages else None,
            }
        report[period] = {"agents": rows, "quota_stalls": {"count": len(stalled), "hours": round(sum(stalled) / 3600, 1)}, "rework": rework}
    return report


def percent(value):
    return "-" if value is None else f"{value * 100:.0f}%"


def print_report(report):
    for period, data in report.items():
        print(f"\n== {period}")
        for row in data["agents"]:
            top = sorted(row["model_share"].items(), key=lambda kv: -kv[1])[:4]
            print(f"  {row['source']}/{row['role']}: {row['requests']} 次请求 {row['hours']}h, 交付 p50 {row['lead_minutes_p50']}m p90 {row['lead_minutes_p90']}m, "
                  f"模型调用 p50 {row['model_calls_p50']}, 上下文 p50 {row['context_p50']}, 工具占时 {percent(row['tool_share'])}")
            print(f"    模型时间去向 {', '.join(f'{k} {percent(v)}' for k, v in top)}; 读 {percent(row['step_share'].get('read'))}"
                  f" 轮询+等待 {percent(row['step_share'].get('poll', 0) + row['step_share'].get('wait', 0))} 的步数; 返工措辞 {row['rework_hints']}")
        stall = data["quota_stalls"]
        if stall["count"]:
            print(f"  额度停摆: {stall['count']} 次, {stall['hours']}h")
        rework = data["rework"]
        if rework:
            print(f"  提交 {rework['commits']} (fix {rework['fix']} / feat {rework['feat']}); 抽样 {rework['fix_sampled']} 个修复删去 {rework['removed_lines']} 行, "
                  f"其中 3 天内写的 {percent(rework['fresh_3d'])}, 7 天内 {percent(rework['fresh_7d'])}")


def main(argv=None):
    home = Path.home()
    parser = argparse.ArgumentParser(description='Measure where Velune development time goes, from agent transcripts and git history.')
    parser.add_argument("--since", default=(dt.date.today() - dt.timedelta(days=21)).isoformat(), help="start date, inclusive (default: 21 days ago)")
    parser.add_argument("--until", default=None, help="end date, exclusive (default: now)")
    parser.add_argument("--by", choices=["week", "day"], default="week")
    parser.add_argument("--repo", default=None, help="repository whose history is measured (default: current checkout)")
    parser.add_argument("--rev", default="develop", help="branch whose history is measured")
    parser.add_argument("--cwd-pattern", default=r"/velune(/|$)|/\.worktrees/velune/", help="regex selecting sessions by working directory")
    parser.add_argument("--codex-root", default=str(home / ".codex/sessions"))
    parser.add_argument("--claude-root", action="append", default=None, help="Claude Code projects directory; repeatable (default: ~/.claude/projects)")
    parser.add_argument("--acpsub-registry", default=str(home / ".local/share/acpsub/registry.json"))
    parser.add_argument("--blame-limit", type=int, default=40, help="fix commits blamed per period (0 skips blame)")
    parser.add_argument("--json", dest="json_path", help="also write the report and per-request records here")
    args = parser.parse_args(argv)

    since = dt.datetime.fromisoformat(args.since).timestamp()
    until = dt.datetime.fromisoformat(args.until).timestamp() if args.until else dt.datetime.now().timestamp() + 1
    pattern = re.compile(args.cwd_pattern)
    cwd_match = lambda cwd: bool(pattern.search(cwd))
    repo = args.repo or git(".", "rev-parse", "--show-toplevel").strip() or "."

    try:
        workers = set(json.loads(Path(args.acpsub_registry).read_text()))
    except (OSError, ValueError):
        workers = set()
    requests, stalls = [], []
    first_day = dt.date.fromtimestamp(since)
    for path in glob.glob(os.path.join(args.codex_root, "*/*/*/*.jsonl")):
        day = re.search(r"(\d{4})/(\d{2})/(\d{2})/[^/]+$", path)
        if day and dt.date(*map(int, day.groups())) < first_day - dt.timedelta(days=7):
            continue
        requests += read_codex(path, cwd_match, workers, since, until)
    for root in args.claude_root or [str(home / ".claude/projects")]:
        for path in glob.glob(os.path.join(root, "*/*.jsonl")):
            if os.path.getmtime(path) < since:
                continue
            found, stopped = read_claude(path, cwd_match, since, until)
            requests += found
            stalls += stopped
    git_periods = read_git(repo, args.rev, since, until, args.by, args.blame_limit)
    report = summarize(requests, stalls, git_periods, args.by)
    print_report(report)
    if args.json_path:
        Path(args.json_path).write_text(json.dumps({"report": report, "requests": [r.as_record() for r in requests]}, ensure_ascii=False, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
