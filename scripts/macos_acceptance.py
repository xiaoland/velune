
import os
import select
import shutil
import signal
import subprocess
import sys
import tempfile
from contextlib import ExitStack, closing, contextmanager
from pathlib import Path

from build_lock import FileLock
from macos_identity import DEVELOPMENT_TEMP as LOCAL_TEMP
from macos_identity import require_gui_location

HOME_PREFIX = "velune-acceptance-"
CANCEL_SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)


@contextmanager
def cancellation():
    received = []
    previous = {kind: signal.signal(kind, lambda signum, _: received.append(signum)) for kind in CANCEL_SIGNALS}
    try:
        yield received
    finally:
        for kind, handler in previous.items():
            signal.signal(kind, handler)


def run_check(command, workspace, receipt, received):
    environment = dict(os.environ, VELUNE_ACCEPTANCE_PID=str(receipt["pid"]),
                       VELUNE_ACCEPTANCE_HOME=receipt["home"],
                       VELUNE_ACCEPTANCE_BUNDLE=receipt["bundlePath"],
                       VELUNE_ACCEPTANCE_WORKSPACE=str(workspace))
    program = command[0]
    executable = workspace / program if "/" in program else shutil.which(program)
    if executable is None:
        raise FileNotFoundError(program)
    executable = Path(executable).resolve(strict=True)
    cwd = Path(receipt["home"])
    require_gui_location(executable, cwd)
    with closing(select.kqueue()) as events:
        events.control([select.kevent(kind, filter=select.KQ_FILTER_SIGNAL) for kind in CANCEL_SIGNALS], 0)
        with subprocess.Popen([str(executable), *command[1:]], cwd=cwd, env=environment,
                              start_new_session=True) as child:
            wait_check(child, events, received)
            code = child.wait()
    if received:
        return 128 + received[0]
    return code if code >= 0 else 128 - code


def wait_check(child, events, received):
    one_shot = select.KQ_EV_ADD | select.KQ_EV_ONESHOT
    try:
        events.control([select.kevent(child.pid, filter=select.KQ_FILTER_PROC, flags=one_shot,
                                     fflags=select.KQ_NOTE_EXIT)], 0)
    except ProcessLookupError:
        return
    while not received:
        if events.control(None, 1)[0].filter == select.KQ_FILTER_PROC:
            return
    try:
        os.killpg(child.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    events.control([select.kevent(0, filter=select.KQ_FILTER_TIMER, flags=one_shot, data=5000)], 0)
    while True:
        event = events.control(None, 1)[0]
        if event.filter == select.KQ_FILTER_PROC:
            return
        if event.filter == select.KQ_FILTER_TIMER:
            child.kill()
            return


def remove_home(launcher, home, scope):
    if home.parent != LOCAL_TEMP or not home.name.startswith(HOME_PREFIX) or home.is_symlink():
        raise launcher.LauncherError("验收临时目录的路径不匹配，保留现场")
    if not home.exists():
        return
    try:
        marker = launcher.read_private_json(home / launcher.common.MARKER)
    except FileNotFoundError:
        home.rmdir()
        return
    if marker != dict(schemaVersion=1, purpose="development", scope=scope):
        raise launcher.LauncherError("验收临时目录的归属标记不匹配，保留现场")
    shutil.rmtree(home)


def old_acceptance(launcher, workspace):
    with launcher.lifecycle_lock(workspace):
        _, bundle, path = launcher.existing_paths(workspace)
        try:
            receipt = launcher.read_private_json(path)
        except FileNotFoundError:
            return None
        if receipt.get("managedAcceptance") is not True:
            return None
        scope = launcher.common.worktree_scope(workspace)
        context = launcher.validated_bundle(bundle, scope)
        return launcher.read_receipt(path, scope, bundle, context)


def release(launcher, workspace, profile, receipt):
    launcher.stop(workspace, profile, expected=receipt)
    with launcher.lifecycle_lock(workspace):
        _, _, path = launcher.existing_paths(workspace)
        current = launcher.read_private_json(path)
        if current.get("managedAcceptance") is not True or not launcher.same_instance(current, receipt):
            raise launcher.LauncherError("验收记录已被另一实例替换，保留原状态目录")
        if receipt.get("temporaryHome") is True:
            remove_home(launcher, Path(receipt["home"]), receipt["scope"])
        path.unlink()


def run_acceptance(launcher, workspace, profile, app, home, preview, check):
    command = check[1:] if check[:1] == ["--"] else check
    if not command:
        raise launcher.LauncherError("请在 -- 后提供需要运行的验收命令")
    workspace = launcher.workspace_path(workspace, profile)
    scope = launcher.common.worktree_scope(workspace)
    supplied_home = launcher.local_development_home(home) if home is not None else None
    lock = workspace / "build-output/build-state/locks/macos-acceptance.lock"
    with cancellation() as received, ExitStack() as owner:
        try:
            owner.enter_context(FileLock(lock, blocking=False))
        except BlockingIOError as error:
            raise launcher.LauncherError("这一工作树已有正在运行的 Mac GUI 验收") from error
        previous = old_acceptance(launcher, workspace)
        if previous is not None:
            release(launcher, workspace, profile, previous)
        if received:
            return 128 + received[0]
        home = supplied_home or Path(tempfile.mkdtemp(prefix=HOME_PREFIX, dir=LOCAL_TEMP))
        receipt = None
        try:
            receipt = launcher.start(workspace, profile, app=app, home=home, preview=preview,
                                     acceptance=True, temporary_home=supplied_home is None)
            if not received and not receipt["finishedLaunching"]:
                launcher.native("ready", receipt["bundlePath"], "--pid", receipt["pid"],
                                "--launched-at", repr(receipt["launchedAt"]), protect=True)
            result = run_check(command, workspace, receipt, received) if not received else 128 + received[0]
        finally:
            if receipt is not None:
                release(launcher, workspace, profile, receipt)
            elif supplied_home is None:
                try:
                    marked = (home / launcher.common.MARKER).exists()
                    if not marked or launcher.status(workspace, profile)["status"] in ("notRunning", "notBuilt"):
                        remove_home(launcher, home, scope)
                    else:
                        print(f"启动身份未确认，验收状态保留在 {home}", file=sys.stderr)
                except (OSError, ValueError, launcher.LauncherError) as error:
                    print(f"验收状态保留在 {home}：{error}", file=sys.stderr)
        return 128 + received[0] if received else result
