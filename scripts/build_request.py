"""Request-level orchestration for platform builds.

This module sits above build_queue's small record protocol.  It owns input
fingerprinting, duplicate reporting and supervision of the admission launcher.
"""
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import build_queue
import build_targets
import macos_preflight
import process_tree
from build_inputs import managed_snapshot
from build_source import snapshot_identity


def normalized_build_command(args):
    command = args.command
    if command and command[0] == "--":
        command = command[1:]
    return command


def run_request_target(args):
    return build_targets.run_target(args, normalized_build_command(args))


def owner_loss(result):
    """Whether the owner disappeared without reporting a real build result."""
    state = result.get("state")
    reason = result.get("reason")
    if state == "canceled":
        return True
    if state != "failed":
        return False
    if reason == "owner-exited":
        return True
    return reason == "launcher-exited-before-result"


def report_merged_request(result, state_dir):
    state = result.get("state", "failed")
    code = result.get("exit")
    code = code if isinstance(code, int) else 1
    if state == "done" and code == 0:
        print("构建请求已合并到相同输入的排队/运行中请求；该请求成功，产物对应本次请求的输入。")
        return 0
    reasons = {
        "stale": "被更新的输入取代",
        "canceled": "请求已取消",
        "failed": "相同输入的构建未成功",
    }
    print(f"构建请求已合并，但未产出成功结果：{reasons.get(state, state)}"
          + (f"（{result.get('reason')}）" if result.get("reason") else ""), file=sys.stderr)
    if state == "failed" and not owner_loss(result) and result.get("target"):
        receipt = Path(state_dir).parent / "results" / build_targets.receipt_file_name(result["target"])
        print(f"失败详情见 {receipt}；Mac 阶段日志在同目录同名 .stages.jsonl。", file=sys.stderr)
    return code if code else 1


def supervise_queued_launcher(launcher, state_dir, record):
    child = subprocess.Popen(launcher, process_group=0)
    build_queue.attach_launcher(state_dir, record["id"], child.pid)
    interrupted = []

    def forward(signum, _frame):
        interrupted.append(signum)
        try:
            os.killpg(child.pid, signum)
        except ProcessLookupError:
            pass

    previous = {sig: signal.signal(sig, forward) for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    try:
        while True:
            code = child.poll()
            if code is not None:
                current = build_queue.load_request(state_dir, record["id"])
                if current and code != 0 and current.get("runner"):
                    process_tree.terminate_process_group(current["runner"], current.get("runner_start"))
                    current = build_queue.load_request(state_dir, record["id"])
                if current and current.get("state") in build_queue.ACTIVE:
                    if interrupted:
                        build_queue.cancel_unfinished(state_dir, record["id"], reason="owner-canceled")
                    else:
                        state = "done" if code == 0 else "failed"
                        build_queue.finish(state_dir, record["id"], state, exit_code=code, reason="launcher-exited-before-result")
                return code
            current = build_queue.load_request(state_dir, record["id"])
            if current and current.get("state") in build_queue.TERMINAL:
                if current.get("state") == "stale" and not current.get("runner"):
                    try:
                        os.killpg(child.pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                    child.wait()
                    print("排队中的构建请求已被更新的输入取代，未执行旧输入构建。", file=sys.stderr)
                    return 3
            time.sleep(0.5)
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)
        if interrupted:
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
            build_queue.cancel_unfinished(state_dir, record["id"], reason="owner-canceled")


def register_or_rerequest(root, state_dir, target, profile, identity, native_only=False):
    """Merge into a live duplicate, or re-register after its owner disappears."""
    key = build_queue.request_key(target, profile, identity)
    crash_retries = 0
    while True:
        record, owner = build_queue.register(state_dir, key, target, profile, identity)
        if owner:
            os.environ["VELUNE_BUILD_QUEUE_ID"] = record["id"]
            os.environ["VELUNE_BUILD_QUEUE_DIR"] = str(state_dir)
            return record, None
        print(f"构建请求已合并到 {record['id']}（相同输入仍在排队或构建）。", flush=True)
        result = build_queue.wait_result(state_dir, record["id"])
        if not owner_loss(result):
            return None, report_merged_request(result, state_dir)
        current_snapshot = managed_snapshot(root, target["platform"], profile, native_only=native_only)
        if snapshot_identity(current_snapshot) != identity:
            print("相同输入构建的 owner 已退出，且输入已变化；请按当前输入重新请求。", file=sys.stderr)
            return None, 3
        if result.get("state") == "failed":
            crash_retries += 1
            if crash_retries > 3:
                print("相同输入构建的 owner 连续异常退出，不再自动重试。", file=sys.stderr)
                return None, report_merged_request(result, state_dir)
        print("相同输入构建的 owner 已取消或异常退出；输入未变，重新登记一次构建。", file=sys.stderr)


def queue_request_or_report(args, root, state_dir):
    if args.platform == "macos":
        problem = macos_preflight.problem(root, args.platform)
        if problem:
            print(problem, file=sys.stderr)
            return None, 1
    snapshot = managed_snapshot(root, args.platform, args.profile, native_only=args.android_native_only)
    identity = snapshot_identity(snapshot)
    target = run_request_target(args)
    return register_or_rerequest(root, state_dir, target, args.profile, identity,
                                 native_only=args.android_native_only)

