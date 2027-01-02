#!/usr/bin/env python3
"""Read local Velune diagnostic shards and compare two observation windows."""

import argparse
import hashlib
import json
import math
import re
import sys
import zlib
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from pathlib import Path

ARCHIVE_LIMIT = 8 * 1024 * 1024
SCHEMA = 1


def timestamp(value):
    if not isinstance(value, str):
        return None
    try:
        result = datetime.fromisoformat(value.replace("Z", "+00:00"))
        return result.astimezone(timezone.utc) if result.tzinfo else None
    except ValueError:
        return None


def digest(value):
    return hashlib.sha256(str(value).encode("utf-8")).hexdigest()


def label(value):
    """Only structured, bounded labels go into reports, never error prose."""
    if not isinstance(value, str) or not value:
        return "-"
    if re.fullmatch(r"[A-Za-z0-9_.:()=-]{1,128}", value):
        return value
    return "sha256:" + digest(value)


def object_value(value):
    if isinstance(value, dict):
        return value
    if isinstance(value, str):
        try:
            result = json.loads(value)
            if isinstance(result, dict):
                return result
        except ValueError:
            pass
    return {}


def fields(entry):
    result = {}
    for span in entry.get("spans") or []:
        result.update(object_value(span))
    result.update(object_value(entry.get("span")))
    result.update(object_value(entry.get("fields")))
    return result


def session_id(field):
    for key in ("logical_conversation_id_sha256", "native_identity_sha256"):
        if field.get(key):
            return label(field[key])
    for key in ("conversation_id", "conversationId", "logical_session_id", "native_session_id"):
        if field.get(key):
            return digest(field[key])
    parameters = object_value(field.get("operation.input"))
    parameters = object_value(parameters.get("parameters", parameters))
    for key in ("conversation_id", "conversationId", "source_conversation_id"):
        if parameters.get(key):
            return digest(parameters[key])
    return label(field.get("session_epoch"))


def source_id(field):
    if field.get("runtime_id") and field.get("source_id"):
        return label(field["runtime_id"]) + "/" + label(field["source_id"])
    parameters = object_value(field.get("operation.input"))
    parameters = object_value(parameters.get("parameters", parameters))
    return label(next((value for value in (
        field.get("runtime_id"), field.get("source_id"), field.get("peer_id"),
        parameters.get("runtime_id"), parameters.get("runtimeId"),
        parameters.get("target_runtime_id"), field.get("runtime_type"),
    ) if value), None))


def event_name(field, entry):
    return label(field.get("velune.event.name") or field.get("event") or entry.get("target"))


def step_key(event, field):
    return (event, label(field.get("velune.operation") or field.get("command") or field.get("job")),
            label(field.get("phase") or field.get("stage")), label(field.get("owner_event")))


def ms_value(field):
    duration = field.get("velune.operation.duration")
    if duration is not None and isinstance(duration, (int, float)) and math.isfinite(duration):
        return max(0, round(duration * 1000))
    duration = field.get("elapsed_ms")
    if isinstance(duration, (int, float)) and math.isfinite(duration):
        return max(0, round(duration))
    return None


def percentile(histogram, percent):
    threshold = math.ceil(sum(histogram.values()) * percent / 100)
    count = 0
    for ms, frequency in sorted(histogram.items()):
        count += frequency
        if count >= threshold:
            return ms
    return None


def groups(counter, hours):
    return [
        {"key": list(key), "count": count, "per_hour": round(count / hours, 4) if hours else None}
        for key, count in sorted(counter.items(), key=lambda pair: (-pair[1], pair[0]))
    ]


def shard_lines(path):
    if path.suffix == ".zlib":
        # The writer never produces an archive of more than one 8 MiB shard.
        # Limit expansion even when inspecting a damaged or untrusted directory.
        inflater = zlib.decompressobj()
        with path.open("rb") as stream:
            data = inflater.decompress(stream.read(ARCHIVE_LIMIT + 1), ARCHIVE_LIMIT + 1)
        if len(data) > ARCHIVE_LIMIT or not inflater.eof or inflater.unused_data:
            raise ValueError("invalid diagnostic archive")
        yield from data.splitlines(keepends=True)
    else:
        with path.open("rb") as stream:
            # Snapshot the current committed prefix. A concurrent append belongs
            # to the next report, and an interrupted final line is counted below.
            remaining = stream.seek(0, 2)
            stream.seek(0)
            while remaining:
                line = stream.readline(remaining)
                if not line:
                    break
                remaining -= len(line)
                yield line


class Report:
    def __init__(self, since, until, response_minutes):
        self.since = since
        self.until = until
        self.response_delay = timedelta(minutes=response_minutes)
        self.first = self.last = None
        self.volume = Counter()
        self.events = Counter()
        self.bad_lines = self.unreadable_shards = 0
        self.failures = []
        self.distributions = defaultdict(Counter)
        self.slow = Counter()
        self.slow_targets = Counter()
        self.processes = defaultdict(list)
        self.reminders = {}
        self.responses = defaultdict(list)
        self.native_responses = set()
        self.retries = Counter()
        self.bytes = 0

    def observe(self, entry, size):
        if not isinstance(entry, dict):
            self.bad_lines += 1
            return
        at = timestamp(entry.get("timestamp"))
        if at is None and isinstance(entry.get("timestamp_unix_ms"), (int, float)):
            try:
                at = datetime.fromtimestamp(entry["timestamp_unix_ms"] / 1000, timezone.utc)
            except (ValueError, OSError, OverflowError):
                pass
        if at is None:
            self.bad_lines += 1
            return
        if (self.since and at < self.since) or (self.until and at >= self.until):
            return
        self.first = min(self.first or at, at)
        self.last = max(self.last or at, at)
        field = fields(entry)
        event = event_name(field, entry)
        self.events[event] += 1
        self.volume[event] += size
        step = step_key(event, field)
        session, source = session_id(field), source_id(field)
        reason = label(field.get("code") or field.get("reason") or field.get("failure_kind"))
        operation_id = label(field.get("velune.operation.id"))
        outcome = field.get("velune.outcome")
        failure_class = label(field.get("error.type"))
        if event == "problem_recorded":
            problem = object_value(field.get("problem"))
            failure_class = label(problem.get("failureClass") or problem.get("failure_class"))
            reason = label(problem.get("code"))
            operation_id = label(problem.get("operationId") or problem.get("operation_id"))
        if (entry.get("level") == "ERROR" or outcome in ("failure", "unknown")
                or field.get("success") is False or event == "problem_recorded"
                or event.endswith("_failed")
                or (event == "reminder_delivery" and field.get("phase") == "failed")):
            key = (failure_class, reason, *step, source, session)
            # History producers write the classified failure and then the timing.
            if event != "runtime_history_read" and not (
                event == "problem_recorded" and (reason == "execution_recovered"
                    or problem.get("resolvedAtUnixMs") or problem.get("resolved_at_unix_ms"))
            ):
                self.failures.append((operation_id, key))

        duration = ms_value(field)
        if event == "velune.operation.summary":
            step = ("velune.operation.completed", step[1], "-", "-")
            try:
                bins = json.loads(field["histogram"])
                if sum(count for _, count in bins) != field["count"]:
                    raise ValueError("inconsistent histogram")
                for ms, count in bins:
                    if not isinstance(ms, int) or not isinstance(count, int) or ms < 0 or count < 0:
                        raise ValueError("invalid histogram")
                self.distributions[step].update(dict(bins))
            except (KeyError, TypeError, ValueError):
                self.bad_lines += 1
        elif duration is not None:
            self.distributions[step][duration] += 1
        threshold = 5000 if step[1] == "bindings.await_changes" else 250
        if event.startswith("slow_") or (duration is not None and duration >= threshold):
            self.slow[(*step, source, session)] += 1
            if event == "slow_change_pass":
                try:
                    for runtime, target in json.loads(field.get("diagnostic_targets", "[]")):
                        self.slow_targets[(*step, label(runtime), label(target))] += 1
                except (ValueError, TypeError):
                    self.bad_lines += 1
        if event == "slow_change_pass":
            for stage in ("activity_and_stores_ms", "file_planning_ms", "source_planning_ms", "delivery_ms"):
                value = field.get(stage)
                if isinstance(value, (int, float)) and math.isfinite(value):
                    self.distributions[(event, "-", stage, "-")][max(0, round(value))] += 1
        if event == "native_retry":
            status = field.get("http_status")
            if isinstance(status, int):
                reason += f":http={status}"
            self.retries[(reason, source, session)] += 1
        process = field.get("process_id")
        if process and event in ("native_process_lifecycle", "native_process_exit"):
            status = (field.get("exit_code"), field.get("signal"))
            exit_reason = reason
            if isinstance(status[0], int):
                exit_reason += f":code={status[0]}"
            if isinstance(status[1], int):
                exit_reason += f":signal={status[1]}"
            self.processes[label(process)].append((at, label(field.get("phase")), exit_reason, source, session))
        if event in ("reminder_delivery", "reminder_response"):
            reminder = (session, source, label(field.get("reminder_id") or str(field.get("reminder_sequence"))))
            if event == "reminder_delivery" and field.get("phase") == "delivered":
                self.reminders.setdefault(reminder, (at, label(field.get("turn_operation_id"))))
            elif event == "reminder_response":
                self.native_responses.add(reminder)
        if event == "velune.execution.turn.finished" and outcome == "success":
            self.responses[session].append((at, operation_id))

    def finish(self):
        hours = (self.last - self.first).total_seconds() / 3600 if self.first else 0
        explicit = {operation for operation, key in self.failures
                    if operation != "-" and key[2] == "operation_failed"}
        failures = Counter(key for operation, key in self.failures
                           if not (operation in explicit and key[2] in
                                   ("velune.operation.completed", "problem_recorded")))
        repeated = Counter({key: n for key, n in failures.items() if n > 1})
        abnormal = Counter()
        for observations in self.processes.values():
            source = next((row[3] for row in observations if row[3] != "-"), "-")
            session = next((row[4] for row in reversed(observations) if row[4] != "-"), "-")
            requested = False
            failure = None
            for _, phase, reason, _, _ in sorted(observations):
                if phase == "stop_requested":
                    requested = True
                if reason.startswith("stdout_eof") and phase in ("exited", "exit_unconfirmed") and not requested:
                    failure = (phase, reason, source, session)
                elif phase == "connection_failed" and failure is None:
                    failure = (phase, reason, source, session)
            if failure:
                abnormal[failure] += 1
        unanswered = Counter()
        pending = 0
        for reminder, (at, operation) in self.reminders.items():
            if reminder in self.native_responses:
                continue
            # Exact turn correlation also works when the receipt was harvested
            # after the turn completed. Uncorrelated later turns cannot establish
            # that this reminder got an answer.
            if operation != "-" and any(op == operation for _, op in self.responses[reminder[0]]):
                continue
            if self.last - at < self.response_delay:
                pending += 1
                continue
            later = any(when >= at for when, _ in self.responses[reminder[0]])
            status = "uncorrelated_response" if later else "no_response_observed"
            unanswered[(status, reminder[1], reminder[0])] += 1
        distributions = []
        for key, histogram in sorted(self.distributions.items()):
            if histogram:
                distributions.append({"key": list(key), "count": sum(histogram.values()),
                                      "p50_ms": percentile(histogram, 50),
                                      "p95_ms": percentile(histogram, 95), "max_ms": max(histogram)})
        return {
            "schema": SCHEMA,
            "coverage": {"first": self.first.isoformat() if self.first else None,
                         "last": self.last.isoformat() if self.last else None,
                         "hours": round(hours, 6), "disk_bytes": self.bytes,
                         "invalid_lines": self.bad_lines, "unreadable_shards": self.unreadable_shards},
            "events": [{"event": event, "count": self.events[event], "bytes": volume}
                       for event, volume in self.volume.most_common()],
            "failure_classes": groups(Counter({(cls,): sum(n for key, n in failures.items() if key[0] == cls)
                                               for cls in {key[0] for key in failures}}), hours),
            "failures": groups(failures, hours), "repeated_failures": groups(repeated, hours),
            "slow_steps": groups(self.slow, hours), "slow_change_targets": groups(self.slow_targets, hours), "duration_distributions": distributions,
            "abnormal_process_exits": groups(abnormal, hours),
            "retries": groups(self.retries, hours),
            "reminders_without_response": groups(unanswered, hours),
            "reminders_pending_observation": pending,
        }


def compare(current, previous):
    if previous.get("schema") != SCHEMA:
        raise ValueError("incompatible report schema")
    changes = []
    for category in ("failures", "repeated_failures", "slow_steps", "slow_change_targets", "duration_distributions",
                     "abnormal_process_exits", "retries", "reminders_without_response"):
        old = {tuple(row["key"]): row for row in previous.get(category, [])}
        for row in current[category]:
            prior = old.get(tuple(row["key"]))
            if prior is None:
                changes.append({"category": category, "status": "new", "current": row})
                continue
            metrics = ("p95_ms", "max_ms") if category == "duration_distributions" else ("per_hour",)
            worse = [metric for metric in metrics if row.get(metric) is not None
                     and prior.get(metric) is not None and row[metric] > prior[metric]]
            if worse:
                changes.append({"category": category, "status": "worse", "metrics": worse,
                                "previous": prior, "current": row})
    return changes


def read_directory(directory, since, until, response_minutes):
    report = Report(since, until, response_minutes)
    paths = sorted(directory.glob("velune.*.jsonl*"))
    paths = [path for path in paths if path.name.endswith((".jsonl", ".jsonl.zlib"))]
    if not paths:
        raise ValueError("no diagnostic shards found")
    for path in paths:
        if path.is_symlink():
            report.unreadable_shards += 1
            continue
        if path.suffix == ".zlib" and path.with_suffix("").exists():
            continue
        try:
            report.bytes += path.stat().st_size
            for line in shard_lines(path):
                try:
                    if not line.endswith(b"\n"):
                        raise ValueError("incomplete log record")
                    report.observe(json.loads(line), len(line))
                except (ValueError, UnicodeError, TypeError, AttributeError, OverflowError):
                    report.bad_lines += 1
        except (OSError, ValueError, zlib.error):
            report.unreadable_shards += 1
    return report.finish()


def print_text(report):
    print("Coverage", json.dumps(report["coverage"], ensure_ascii=False))
    for category in ("events", "failure_classes", "failures", "repeated_failures", "slow_steps", "slow_change_targets",
                     "duration_distributions", "abnormal_process_exits", "retries",
                     "reminders_without_response", "comparison"):
        if category in report:
            print(f"\n{category} ({len(report[category])})")
            for row in report[category]:
                print(json.dumps(row, ensure_ascii=False, sort_keys=True))
    print("\nreminders_pending_observation", report["reminders_pending_observation"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, nargs="?")
    parser.add_argument("--log-dir", type=Path)
    parser.add_argument("--previous", type=Path, help="JSON report from the previous run")
    parser.add_argument("--since", help="inclusive RFC3339 timestamp")
    parser.add_argument("--until", help="exclusive RFC3339 timestamp")
    parser.add_argument("--response-minutes", type=int, default=10)
    parser.add_argument("--json", action="store_true", help="emit a reusable baseline to stdout")
    args = parser.parse_args()
    directory = args.log_dir or args.directory
    if directory is None or not directory.is_dir():
        parser.error("provide an existing log directory")
    since, until = timestamp(args.since), timestamp(args.until)
    if ((args.since and since is None) or (args.until and until is None)
            or (since and until and since >= until) or args.response_minutes <= 0):
        parser.error("invalid observation window")
    try:
        report = read_directory(directory, since, until, args.response_minutes)
        if args.previous:
            with args.previous.open() as previous:
                report["comparison"] = compare(report, json.load(previous))
    except (OSError, ValueError) as error:
        parser.error(str(error))
    if args.json:
        json.dump(report, sys.stdout, ensure_ascii=False, indent=2)
        print()
    else:
        print_text(report)
    return 1 if report["coverage"]["unreadable_shards"] or report["coverage"]["first"] is None else 0


if __name__ == "__main__":
    sys.exit(main())
