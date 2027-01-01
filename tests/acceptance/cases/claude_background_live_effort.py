from __future__ import annotations

import os
import subprocess
import sys

from cases.claude_background_follow_up import (
    FIRST, SECOND, REPLY, TASK_TITLE, NATIVE_TOKEN, MessagesProvider, wrapper,
)
from velune_acceptance import Context, Skip
from velune_acceptance.app import Driver, texts

REQUIRES = ("claude",)
RUNTIME = "acceptance-claude-effort"
MODEL = "claude-haiku-5-5"


def run(ctx: Context) -> None:
    if sys.platform != "darwin":
        raise Skip("needs sandbox-exec to confine the real Claude CLI to the fixture")
    bindings = ctx.bindings
    api = bindings.application_api
    project = ctx.isolated.project
    provider = MessagesProvider(project, ctx.timeout)
    shell = ctx.isolated.root / "bash"
    shell.write_text('#!/bin/sh\nexec /bin/bash --noprofile --norc "$@"\n')
    shell.chmod(0o700)
    os.environ.update(
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", DISABLE_AUTOUPDATER="1",
        SHELL=str(shell), TERM="dumb", ANTHROPIC_AUTH_TOKEN=NATIVE_TOKEN,
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{provider.port}",
    )
    binary = wrapper(ctx.tool("claude"), ctx.isolated.root)
    version = subprocess.check_output([str(binary), "--version"], text=True).split()[0]
    ctx.facts["claude"] = version
    if tuple(map(int, version.split("."))) < (2, 1, 327):
        provider.close()
        raise Skip("needs Claude Code 2.1.327 or later")

    driver = Driver(bindings, bindings.bindings.BindingOptions(
        home_directory=str(ctx.isolated.state), resources_directory=str(ctx.isolated.resources),
    ), RUNTIME, ctx.timeout)
    app = driver.app

    def compose(text, effort):
        return api.ComposedTurn(text=text, effort=effort,
                                permission_mode="bypassPermissions", attachments=[])

    def owners():
        session = driver.key.split(":", 1)[1]
        launches = (ctx.isolated.root / "launches").read_text().splitlines()
        return [int(pid) for pid, argv in (line.split(" ", 1) for line in launches)
                if session in argv.split()]

    def active():
        return any(task.title == TASK_TITLE and task.status.name == "RUNNING"
                   for task in app.background_tasks(RUNTIME, driver.key).tasks)

    try:
        runtime = api.RuntimeInstance(
            id=RUNTIME, name="Isolated Claude Haiku", enabled=True,
            type_id=bindings.conversation.RuntimeKind.CLAUDE_CODE, gateway_id="default",
            settings={"binary": str(binary), "agentDir": str(ctx.isolated.dir("claude-home"))},
        )
        execution = api.RuntimeExecution(transport=api.RuntimeTransport.LOCAL(),
            home=api.RuntimeHome.EXISTING(path=str(ctx.isolated.home)), remote_resources_directory=None)
        model = bindings.conversation.ModelSelection.NATIVE(provider_id=None, model_id=MODEL)
        app.upsert_runtime_with_execution(runtime, execution)
        driver.key = app.create_conversation(RUNTIME, str(project), model).snapshot.conversation.id
        app.send_turn(RUNTIME, driver.key, RUNTIME, model, compose(FIRST, "low"))
        driver.wait("first reply and active Bash", lambda snapshot:
                    snapshot.run_state.name == "IDLE" and REPLY["first"] in texts(snapshot)
                    and (project / "started").exists() and active())
        first_pid, = owners()
        ctx.facts["session_launches"] = [first_pid]
        ctx.passed("haiku_background_bash_survives_the_first_reply")

        operation = api.SendQueueOperation.ADD(
            source_runtime_id=RUNTIME, target_runtime_id=RUNTIME,
            selection=model, turn=compose(SECOND, "high"),
        )
        result = app.send_queue(RUNTIME, driver.key, operation, submission_id="live-haiku-effort")
        assert result.submission_receipt is not None
        if result.submission_receipt.is_QUEUED():
            assert result.snapshot.follow_up.waiting.name == "DELIVERY_CONFIRMATION"
            assert result.snapshot.follow_up.queue[0].operation_id
        else:
            assert result.submission_receipt.is_SENDING(), result.submission_receipt
        assert provider.second_arrived.wait(ctx.timeout), provider.requests
        ctx.facts["session_launches"] = owners()
        assert owners() == [first_pid] and active() and not (project / "completed").exists()
        low = next(request for request in provider.requests if request["stage"] == "first")
        high = next(request for request in provider.requests if request["stage"] == "second")
        assert low["model"] == high["model"] == MODEL, provider.requests
        assert (low["effort"], high["effort"]) == ("low", "high"), provider.requests
        ctx.passed("queued_input_changes_native_effort_in_the_same_child")

        provider.release_second.set()
        driver.wait("queued reply while Bash is still running", lambda snapshot:
                    snapshot.run_state.name == "IDLE" and REPLY["second"] in texts(snapshot)
                    and not snapshot.follow_up.queue and active())
        assert owners() == [first_pid] and not (project / "completed").exists()
        ctx.passed("queued_input_receives_its_reply_during_background_work")

        (project / "release").touch()
        provider.release_callback.set()
        driver.wait("callback and idle", lambda snapshot:
                    snapshot.run_state.name == "IDLE" and REPLY["callback"] in texts(snapshot))
        def exited(_snapshot):
            try:
                os.kill(first_pid, 0)
                return False
            except ProcessLookupError:
                return True

        driver.wait("child should release after the callback settles", exited)
        assert owners() == [first_pid]
        ctx.passed("callback_finishes_and_child_releases")
        driver.close_when_idle()
    except BaseException:
        (project / "release").touch()
        provider.release()
        driver.abandon()
        raise
    finally:
        ctx.facts["requests"] = provider.requests
        provider.close()
