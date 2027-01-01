"""Read per-stage timing evidence produced by the managed macOS build shell."""
import json
from pathlib import Path

REQUIRED_MACOS_STAGES = ("rust", "bindgen", "swift", "package_sign")


def paths(state, profile, purpose):
    base = Path(state) / "results" / f"macos-{profile}-{purpose}"
    return {
        "log": base.with_name(base.name + ".stages.jsonl"),
        "rust": base.with_name(base.name + ".native.json"),
        "plan": base.with_name(base.name + ".native-plan.json"),
        "publish": base.with_name(base.name + ".native-publish.json"),
    }


def load_json(path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError, TypeError):
        return {}


def queue_seconds(environment):
    try:
        gate = float(environment.get("VELUNE_ADMISSION_GATE_S", "0"))
        waited = float(environment.get("VELUNE_ADMISSION_WAITED_S", "0"))
    except (TypeError, ValueError):
        return 0.0
    return round(max(0.0, gate) + max(0.0, waited), 3)


def timed_entry(seconds, *, segments=1, completed=True, failed=False):
    return {"seconds": round(max(0.0, seconds), 3), "segments": segments,
            "completed": completed, "failed": failed}


def shell_stages(path):
    stages = {}
    try:
        lines = Path(path).read_text().splitlines()
    except OSError:
        return stages
    for line in lines:
        try:
            record = json.loads(line)
            name = record["name"]
            duration = float(record["end"]) - float(record["start"])
        except (ValueError, KeyError, TypeError):
            continue
        entry = stages.setdefault(name, {"seconds": 0.0, "segments": 0, "completed": False, "failed": False})
        entry["seconds"] += max(0.0, duration)
        entry["segments"] += 1
        entry["completed"] = entry["completed"] or record.get("status") == "ok"
        entry["failed"] = entry["failed"] or record.get("status") != "ok"
    for entry in stages.values():
        entry["seconds"] = round(entry["seconds"], 3)
    return stages


def macos_receipt(state, profile, purpose, environment, input_check_seconds, input_recheck_seconds, extra_queue_seconds=0.0):
    locations = paths(state, profile, purpose)
    stages = {
        "queue": timed_entry(queue_seconds(environment) + max(0.0, extra_queue_seconds)),
        "input_check": timed_entry(input_check_seconds),
    }
    stages.update(shell_stages(locations["log"]))
    for name in REQUIRED_MACOS_STAGES:
        stages.setdefault(name, timed_entry(0, segments=0, completed=False))
    stages["input_recheck"] = timed_entry(input_recheck_seconds)

    rust = load_json(locations["rust"])
    plan = load_json(locations["plan"])
    publish = load_json(locations["publish"])
    if rust:
        cache = {"status": rust.get("status"), "key": rust.get("key"),
                 "cargo_started": bool(rust.get("cargo_started")), "reason": rust.get("reason")}
    elif plan:
        cache = {"status": str(plan.get("status")) + ":before-cargo", "key": plan.get("key"),
                 "cargo_started": False, "reason": plan.get("reason")}
    else:
        cache = {"status": "not-reached", "key": None, "cargo_started": False,
                 "reason": "构建在进入 Rust 阶段前结束"}
    if publish:
        cache["publish"] = publish.get("status")
        cache["publish_reason"] = publish.get("reason")
    stages["rust"].update({"cache": cache["status"], "cargo_started": cache["cargo_started"]})
    return stages, cache


def reuse_receipt(environment, input_check_seconds, reuse_check_seconds, extra_queue_seconds=0.0):
    return {
        "queue": timed_entry(queue_seconds(environment) + max(0.0, extra_queue_seconds)),
        "input_check": timed_entry(input_check_seconds),
        "reuse_check": timed_entry(reuse_check_seconds),
    }
