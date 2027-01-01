
import argparse
import json
import os
import re
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from textwrap import dedent

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tests/acceptance"))
from velune_acceptance import bindings, isolation


def check_bash(scratch):
    workflow = (ROOT / ".github/workflows/pr-checks.yml").read_text()
    step = workflow.split("      - name: Check shell syntax and whitespace\n        run: |\n", 1)[1]
    command = dedent(step.split("      - name:", 1)[0])
    scripts = re.findall(r"scripts/[a-z-]+\.sh", command)
    assert len(set(scripts)) == 5
    subprocess.run(["bash", "-c", command], cwd=ROOT, check=True)
    (scratch / "scripts").mkdir()
    for script in scripts:
        (scratch / script).write_text("true\n")
    for script in scripts:
        path = scratch / script
        path.write_text("if then\n")
        result = subprocess.run(["bash", "-c", command], cwd=scratch, capture_output=True)
        assert result.returncode != 0, script
        path.write_text("true\n")
    print("五个实际脚本通过，每个位置的语法错误均被 CI 步骤拦下。")


def check_model_key():
    witness = """
        import assert from 'node:assert/strict';
        import {encodeCohubModelKey as encode, decodeCohubModelKey as decode}
            from './packages/agent-runtime/resources/cohub_history.mjs';
        const key = encode("p", "a::b", "cohub");
        const other = encode("a", "b", "p");
        assert.notEqual(key, other);
        assert.deepEqual(decode(key), {harness: "cohub", provider: "p", modelId: "a::b"});
        assert.deepEqual(decode(other), {harness: "p", provider: "a", modelId: "b"});
    """
    subprocess.run(["node", "--input-type=module", "-e", witness], cwd=ROOT, check=True)
    print("Cohub 两个原先碰撞的模型标识分别往返。")


def check_composer(app, api, binding):
    owner = app.composer_owner_id()
    context = api.ComposerContextKey.CONVERSATION(owner, "audit-conversation")
    op = api.ComposerInputOperation

    def choices(runtime):
        return api.ComposerTargetChoices(runtime_id=runtime, runtime_owner_id=owner,
                                         choices=[], choice_edited=True)

    app.manage_composer_inputs(op.ENSURE_TARGET(context, choices("initial")))
    stale = app.read_composer_target(context).revision
    app.manage_composer_inputs(op.FORGET(context))
    app.manage_composer_inputs(op.ENSURE_TARGET(context, choices("client-b")))
    recreated = app.read_composer_target(context)
    assert recreated.choices.runtime_id == "client-b" and recreated.revision > stale
    try:
        app.manage_composer_inputs(op.SAVE_TARGET(context, stale, choices("client-a")))
    except binding.BindingError.Diagnostic as error:
        assert error.kind == binding.BindingFailureKind.CONFLICT, error
    else:
        raise AssertionError("过期的目标修订应被拒绝")
    assert app.read_composer_target(context) == recreated
    print("重建后的选择保留，旧修订保存返回冲突。")

    view = app.with_client_view("audit-archive")
    composed = view.with_composer_authority(app)
    view.shutdown_stopping_work()
    for read in (composed.list, lambda: composed.read_composer_target(context)):
        try:
            read()
        except binding.BindingError.Diagnostic as error:
            assert error.code == "application_closed", error
        else:
            raise AssertionError("关闭视图后的所有读取均应被拒绝")
    print("关闭视图后，普通请求与转发给共享存储的请求都返回已关闭。")


def check_new_schedule(app, sdk, iso):
    api = sdk.application_api
    app.upsert_runtime(api.RuntimeInstance(
        id="audit", name="隔离运行时", type_id=sdk.conversation.RuntimeKind.CODEX166,
        gateway_id="default", settings={"binary": "/synthetic/unused", "agentDir": str(iso.home),
                                        "nodeBinary": "/synthetic/unused-node"}))
    seed = api.ScheduledTask(
        id="", revision=0, name="隔离计划", prompt="合成输入", time_zone="Asia/Shanghai",
        rrule="DTSTART;TZID=Asia/Shanghai:20990101T090000\nRRULE:FREQ=DAILY;COUNT=1",
        status=api.ScheduledTaskStatus.ACTIVE,
        target=api.ScheduledTarget.NEW_CONVERSATION("audit", [], False),
        model=None, effort=None, permission_mode=None, notify_only_failures=False,
        next_run_at_unix_ms=None, source=None, issue=None)
    row, = app.scheduled_tasks(api.ScheduledTasksOperation.SAVE(seed)).tasks
    assert row.status == api.ScheduledTaskStatus.ACTIVE and row.next_run_at_unix_ms is not None
    assert row.id and row.revision == 1
    app.scheduled_tasks(api.ScheduledTasksOperation.DELETE(row.id, row.revision))
    print("首次 Save 可直接得到 Active 和有效的未来触发时间。")


RECOVERY = {
    "Waiting": "Skipped", "Dispatching": "OutcomeUnknown", "Running": "OutcomeUnknown",
    "Completed": "Completed", "Failed": "Failed", "OutcomeUnknown": "OutcomeUnknown",
    "Skipped": "Skipped",
}


def check_recovery(open_app, state, api):
    db = state / "scheduled-tasks.sqlite3"
    with sqlite3.connect(db) as sql:
        expected = {}
        for phase, fallback in RECOVERY.items():
            for outcome, settled in [(None, "OutcomeUnknown"), ("completed", "Completed"),
                                     ("failed", "Failed"), ("cancelled", "Failed")]:
                row_id = f"{phase}-{outcome}"
                expected[row_id] = settled if phase in ("Dispatching", "Running") else fallback
                due = len(expected)
                body = dict(id=row_id, taskId="audit-task", definitionRevision=1,
                            dueAtUnixMs=due, phase=phase[:1].lower() + phase[1:],
                            runtimeId="audit-runtime", conversationId="audit-conversation",
                            turnOutcome=outcome, detail=None, cwd=None)
                sql.execute("INSERT INTO runs VALUES (?, ?, ?, ?, ?, ?)",
                            (row_id, body["taskId"], due, "", phase, json.dumps(body)))
    enum = api.ScheduledRunPhase
    assert {member.name.replace("_", "").lower() for member in enum} == {
        phase.lower() for phase in RECOVERY
    }
    for _ in range(2):
        app = open_app()
        try:
            runs = app.scheduled_tasks(api.ScheduledTasksOperation.LIST()).runs
            actual = {r.id: r.phase.name.replace("_", "").lower() for r in runs}
            assert set(actual) == set(expected), set(actual) ^ set(expected)
            for key, value in expected.items():
                assert actual[key] == value.lower(), (key, value, actual[key])
        finally:
            app.shutdown()
    post = set(expected.values())
    sufficient = 0
    for mask in range(1 << len(RECOVERY)):
        predicate = {phase for bit, phase in enumerate(RECOVERY) if mask & (1 << bit)}
        if post <= predicate:
            sufficient += 1
        else:
            witness = next(iter(post - predicate))
            assert RECOVERY[witness] not in predicate
    assert sufficient == 8
    print("7 种阶段 × 4 种回执经两次打开均符合恢复映射，128 个阶段谓词中恰有 8 个恒真。")


def main():
    if not __debug__:
        raise SystemExit("重放需要启用 Python 断言")
    parser = argparse.ArgumentParser(description='在隔离目录验证修复后的公开绑定、CI 门禁和调度恢复映射。')
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--bindgen", type=Path, required=True)
    args = parser.parse_args()
    library, generator = args.library.resolve(strict=True), args.bindgen.resolve(strict=True)
    (ROOT / "tmp").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="invariant-replay-", dir=ROOT / "tmp") as directory:
        scratch = Path(directory)
        check_bash(scratch)
        check_model_key()
        generated = scratch / "generated"
        subprocess.run([generator, "generate", "-l", "python", "-n", "-o", generated, library],
                       cwd=ROOT, env={**os.environ, "CARGO_NET_OFFLINE": "true"}, check=True)
        (generated / library.name).symlink_to(library)
        iso = isolation.enter(scratch, explicit_resources=None)
        sdk = bindings.load(generated, scratch / "bindings", "audit_bindings")
        options = sdk.bindings.BindingOptions(home_directory=str(iso.state),
                                               resources_directory=str(iso.resources))

        def open_app():
            return sdk.bindings.VeluneApplication.open(options)

        app = open_app()
        try:
            check_composer(app, sdk.application_api, sdk.bindings)
            check_new_schedule(app, sdk, iso)
        finally:
            app.shutdown()
        check_recovery(open_app, iso.state, sdk.application_api)


if __name__ == "__main__":
    main()
