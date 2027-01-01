#!/usr/bin/env python3
"""Read-only counterfactual of the Mac admission policy using recorded samples."""

import argparse
import bisect
import collections
import datetime as dt
import json
import statistics
from pathlib import Path

import admission_policy as policy


def records(paths):
    for path in paths:
        with path.open(encoding="utf-8") as source:
            for line in source:
                try:
                    entry = json.loads(line)
                    yield dt.datetime.fromisoformat(entry["at"]).timestamp(), entry
                except (KeyError, TypeError, ValueError):
                    continue


def lease_spans(samples):
    active, spans, previous = {}, collections.defaultdict(list), None
    for at, sample in samples:
        keys = {tuple(lease[:2]) for lease in sample.get("leases", [])}
        for key in list(active):
            if key not in keys or at - previous > 30:
                spans[key].append((active.pop(key), previous))
        for key in keys:
            active.setdefault(key, at)
        previous = at
    for key, first in active.items():
        spans[key].append((first, previous))
    return spans


def reconstruct(completions, samples):
    """Match old end-only entries to sampled lease spans; skip ambiguous spans."""
    start, end = samples[0][0], samples[-1][0]
    spans = lease_spans(samples)
    by_key = collections.defaultdict(list)
    for at, entry in completions:
        if start <= at <= end and "cost" in entry:
            by_key[entry["label"], entry["cost"]].append((at, entry))
    jobs, omitted = [], 0
    for key, entries in by_key.items():
        windows = spans.get(key, [])
        ends = [last for _, last in windows]
        for at, entry in entries:
            if "started_at" in entry and "duration_s" in entry:
                began = dt.datetime.fromisoformat(entry["started_at"]).timestamp()
                duration = max(.01, entry["duration_s"])
            else:
                index = bisect.bisect_right(ends, at + 1) - 1
                if index < 0:
                    omitted += 1
                    continue
                first, last = windows[index]
                # A short unsampled build or two identical builds with no gap
                # cannot reliably be assigned a duration from aggregate leases.
                if at - last > 20 or sum(first <= t <= last + 20 for t, _ in entries) != 1:
                    omitted += 1
                    continue
                began = first - 2.5
                duration = max(.01, at - began)
            wait = entry.get("gate_s", 0) + entry.get("waited_s", 0)
            arrival = began - wait
            if arrival < start or began >= end:
                omitted += 1
                continue
            pid = len(jobs) + 1
            footprint = entry.get("footprint_gib", entry.get("peak_gib", entry["cost"]))
            jobs.append(dict(id=str(pid), pid=pid, label=entry["label"], cost=entry["cost"], footprint=max(0, footprint),
                             arrived=arrival, original_start=began, original_end=began + duration, duration=duration, observed_wait=wait,
                             priority=entry.get("priority", False), gated=True, shared=True))
    return sorted(jobs, key=lambda job: job["arrived"]), omitted


def sample_baselines(samples, jobs, restore):
    """Only add back estimated resident memory for matched original jobs."""
    ordered = sorted(jobs, key=lambda job: job["original_start"])
    next_job, running = 0, []
    result = []
    for at, sample in samples:
        while next_job < len(ordered) and ordered[next_job]["original_start"] <= at:
            running.append(ordered[next_job])
            next_job += 1
        running = [job for job in running if job["original_end"] >= at]
        original = collections.Counter(tuple(lease[:2]) for lease in sample.get("leases", []))
        restored = 0
        if restore:
            for job in running:
                key = job["label"], job["cost"]
                if original[key]:
                    original[key] -= 1
                    restored += job["footprint"]
        result.append(sample["available_gib"] + restored)
    return result


def statistics_for(waits):
    waits = sorted(waits)
    return dict(total_hours=round(sum(waits) / 3600, 3), median_s=round(statistics.median(waits), 2) if waits else None,
                p90_s=round(waits[int(.9 * (len(waits) - 1))], 2) if waits else None,
                max_s=round(max(waits), 2) if waits else None)


def simulate(samples, jobs, baselines, *, single_slot, idle_cores, reserve):
    waiting, running, waits = [], [], []
    next_job = 0
    sample_index = 0
    peak_excess = peak_budget_excess = peak_running = 0
    excess_seconds = 0
    now = samples[0][0]
    # Event-driven: reevaluate after arrivals, completions, or each pressure sample.
    # No CPU/memory stress and no writes to the log directory.
    while next_job < len(jobs) or waiting or running:
        while sample_index + 1 < len(samples) and samples[sample_index + 1][0] <= now:
            sample_index += 1
        sample = samples[sample_index][1]
        baseline = baselines[sample_index]
        while next_job < len(jobs) and jobs[next_job]["arrived"] <= now:
            waiting.append(jobs[next_job])
            next_job += 1
        running = [job for job in running if job["ends"] > now]
        available = baseline - sum(job["footprint"] for job in running)
        mem = dict(available=available * policy.GIB, pressure=sample["pressure"], swap_used=0)
        rates = dict(swapins_mib_s=max(0, sample.get("swapin_mib_s", 0)), swapouts_mib_s=max(0, sample.get("swapout_mib_s", 0)),
                     compression_mib_s=sample.get("compression_mib_s", 0), idle_cores=sample.get("idle_cores", idle_cores))
        while waiting and (not single_slot or not running):
            trees = {job["pid"]: job["footprint"] * policy.GIB for job in running}
            room = policy.headroom(running, mem, trees, reserve * policy.GIB)
            selected, _ = policy.choose(waiting, running, mem, rates, room, now, darwin=True, lock_available=True)
            if selected is None:
                break
            job = next(job for job in waiting if job["id"] == selected)
            waiting.remove(job)
            waits.append(now - job["arrived"])
            running.append(dict(job, ends=now + job["duration"]))
            mem["available"] -= job["footprint"] * policy.GIB
        reserved = sum(max(job["footprint"], job["cost"]) for job in running)
        excess = max(0, reserved - baseline) if running else 0
        budget_excess = max(0, reserved + reserve - baseline) if running else 0
        peak_excess = max(peak_excess, excess)
        peak_budget_excess = max(peak_budget_excess, budget_excess)
        peak_running = max(peak_running, len(running))
        if next_job == len(jobs) and not waiting and not running:
            break
        events = [job["ends"] for job in running]
        if next_job < len(jobs):
            events.append(jobs[next_job]["arrived"])
        if sample_index + 1 < len(samples):
            events.append(samples[sample_index + 1][0])
        if not events:
            # End of evidence while remaining jobs are blocked by severe pressure.
            break
        next_at = min(events)
        if excess > 0:
            excess_seconds += next_at - now
        now = next_at
    return dict(**statistics_for(waits), started=len(waits), unstarted=len(jobs) - len(waits),
                peak_concurrent=peak_running, peak_over_available_gib=round(peak_excess, 3),
                peak_over_budget_with_reserve_gib=round(peak_budget_excess, 3),
                seconds_over_available=round(excess_seconds, 1), extrapolated_tail_s=round(max(0, now - samples[-1][0]), 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--log-dir", type=Path, required=True)
    parser.add_argument("--idle-cores", type=float, default=2, help="assumed CPU idle cores when missing from historical samples")
    parser.add_argument("--reserve-gib", type=float, default=1.5)
    args = parser.parse_args()
    samples = sorted(records(sorted(args.log_dir.glob("pressure-*.jsonl"))), key=lambda pair: pair[0])
    completions = sorted(records([args.log_dir / "admission.jsonl"]), key=lambda pair: pair[0])
    if not samples:
        parser.error("no pressure samples")
    jobs, omitted = reconstruct(completions, samples)
    result = dict(samples=len(samples), period=[dt.datetime.fromtimestamp(samples[i][0]).isoformat() for i in (0, -1)],
                  matched_jobs=len(jobs), omitted_jobs=omitted, observed=statistics_for([job["observed_wait"] for job in jobs]),
                  assumed_idle_cores=args.idle_cores, reserve_gib=args.reserve_gib,
                  assumptions=["仅回放可匹配的已完成租约；只有结束时刻的记录以首个采样前 2.5 秒推断开始时刻。",
                               "根据记录的等待时长反推到达时刻；并发时假设任务运行时长不变。",
                               "每项任务以固定峰值 footprint 近似占用，尚未兑现的预估仅预留一次。",
                               "压缩速率不参与判断，memory level 取正常值，swap 容量视为未知，优先级视为普通 agent，CPU 采用设定的空闲核数。",
                               "相邻样本间沿用上一读数，必要时延伸末尾样本；未模拟旧锁竞争、远端或工作树依赖。",
                               "恢复基线仅加回已匹配的原任务 footprint；保守基线直接使用观测可用量，可能重复反映历史任务占用。"], scenarios={})
    for name, restore in (("restore_matched_footprints", True), ("observed_available_only", False)):
        baselines = sample_baselines(samples, jobs, restore)
        result["scenarios"][name] = {name: simulate(samples, jobs, baselines, single_slot=single,
                                                  idle_cores=args.idle_cores, reserve=args.reserve_gib)
                                     for name, single in (("single_slot", True), ("dynamic", False))}
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
