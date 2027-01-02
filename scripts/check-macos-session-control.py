"""Exercise real Conversation menu controls on an isolated CI desktop."""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import time

from macos_identity import prepare_development_home, validate_bundle
from macos_session_control import exercise_control

if os.environ.get('GITHUB_ACTIONS') != 'true':
    raise SystemExit('This check requires an isolated GitHub macOS runner desktop.')

out = pathlib.Path(sys.argv[1]).resolve()
app = pathlib.Path(sys.argv[2]).resolve()
check = sys.argv[3]
assert check in ('session-control', 'remote-delivery')
root = pathlib.Path(os.environ['RUNNER_TEMP']).resolve() / ('ci-remote' if check == 'remote-delivery' else 'ci-control')
state = root / 'state'
home = state / 'harness-user' / '.codex'
workspace = root / 'workspace'
scope = validate_bundle(app, purpose='development')['scope']
prepare_development_home(state, scope)
home.mkdir(parents=True, mode=0o700)
workspace.mkdir()
# Persist an isolated runtime registration using the product's configuration schema.
# The conversation itself and its history are created by the real Codex app-server.
config = {
    "schemaVersion": 13,
    "gateways": [{"id": "default", "name": "Fixture", "providers": []}],
    "agentRuntimes": [],
    "agentHarnesses": [
        {
            "id": "ci-codex",
            "name": "Codex Fixture",
            "enabled": True,
            "typeId": "codex-0.166",
            "gatewayId": "default",
            "runtimeBinding": {"kind": "bound", "runtimeId": "local", "home": {"kind": "inherit"}},
            "settings": {"binary": os.environ['CI_CODEX'], "agentDir": str(home), "nodeBinary": shutil.which("node")},
        }
    ],
    "modelTemplates": [],
    "conversationBrowserGroupLimit": 20,
    "conversationBrowserTotalLimit": 200,
    "outlinePresentation": "popover",
    "linkedConversationOpening": "currentTab",
    "usageDisplay": "used",
    "contextUsageDisplay": "used",
    "statusLine": ["contextUsage"],
    "conversationBrowserPreferences": {
        "grouping": "none",
        "runtimeId": None,
        "project": "all",
        "collapsed": [],
        "groupSort": "activity",
        "groupOrder": [],
    },
}
(state / 'generic-config.json').write_text(json.dumps(config))
(out / 'config.json').write_text(json.dumps(config, indent=2))
output = out / 'fixture.log'
fixture = subprocess.Popen(
    [
        sys.executable,
        'scripts/macos-session-control-fixture.py',
        '--codex-home',
        str(home),
        '--workspace',
        str(workspace),
        '--mode',
        'socket',
        '--socket',
        str(root / 'owner.sock'),
    ],
    stdin=subprocess.PIPE,
    stdout=output.open('w'),
    stderr=subprocess.STDOUT,
    text=True,
)
proc = None
transport_log = subprocess.Popen(
    ['/usr/bin/log', 'stream', '--style', 'compact', '--level', 'debug',
     '--predicate', 'subsystem == "local.velune" AND category == "transport"'],
    stdout=(out / 'transport.log').open('w'), stderr=subprocess.STDOUT,
)


def wait(condition, seconds=90):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        value = condition()
        if value:
            return value
        time.sleep(1)
    raise TimeoutError('condition did not become true')


def ui(*args):
    return subprocess.run(
        [str(out / 'ui'), str(proc.pid), *args], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT
    )


def shot(name):
    subprocess.run(['screencapture', '-x', str(out / (name + '.png'))], check=True)
    (out / (name + '.ax.txt')).write_text(ui('dump').stdout)


try:

    def fixture_ready():
        if fixture.poll() is not None:
            raise RuntimeError(output.read_text())
        return next(
            (json.loads(line) for line in output.read_text().splitlines() if line.startswith('{"ready":')), None
        )

    ready = wait(fixture_ready, 180)
    (out / 'fixture.json').write_text(json.dumps(ready, indent=2))
    shutil.copyfile(home / 'config.toml', out / 'runtime-config.toml')
    shutil.copyfile(workspace.parent / 'native-list.json', out / 'native-list.json')
    executable = app / 'Contents/MacOS/VeluneDev'
    env = {key: os.environ[key] for key in ('PATH', 'LANG', 'LC_ALL') if key in os.environ}
    env.update(HOME=str(home.parent), CFFIXED_USER_HOME=str(home.parent), VELUNE_HOME=str(state), CODEX_HOME=str(home), NO_PROXY='localhost,127.0.0.1,::1')
    proc = subprocess.Popen(
        [str(executable), '-AppleLanguages', '(en)'],
        env=env,
        stdout=(out / 'app.log').open('w'),
        stderr=subprocess.STDOUT,
    )
    time.sleep(8)
    if proc.poll() is not None:
        raise RuntimeError((out / 'app.log').read_text())
    print(ui('activate').stdout, flush=True)
    time.sleep(3)
    shot('initial')

    # The CI VM may request local-network access for its development process.
    # Inspect the actual foreground dialog and click the visible Allow button.
    def permit_network():
        permission = subprocess.run([str(out / 'ui'), 'front', 'allow-local-network'], text=True, capture_output=True)
        with (out / 'permission.log').open('a') as log:
            log.write(permission.stdout + permission.stderr)
        if permission.returncode == 0:
            time.sleep(2)
            shot('permission-approved')

    permit_network()

    panel = out / 'network-check.png'
    subprocess.run(['screencapture', '-x', str(panel)], check=True)
    permission = ui('allow-network-screenshot', str(panel))
    (out / 'permission-screen.log').write_text(permission.stdout)
    if permission.returncode == 0:
        time.sleep(2)
        shot('permission-screen-approved')
    print((out / 'initial.ax.txt').read_text()[:4000], flush=True)
    ui('activate')
    click = ui('menu', 'Conversations')
    (out / 'menu-click.log').write_text(click.stdout)
    click.check_returncode()
    time.sleep(2)
    shot('session-menu')
    tree = (out / 'session-menu.ax.txt').read_text()
    print(tree[:6000], flush=True)
    visible = [
        line
        for line in tree.splitlines()
        if line.startswith('AXMenuItem\t') and line.split('\t')[5] != '0.0,768.0' and line.split('\t')[5]
    ]
    (out / 'visible-menu.txt').write_text('\n'.join(visible))
    assert any('Send Message' in line for line in visible), 'open Conversations menu not observed'
    print('Real Conversations menu visible', flush=True)
    if check == 'remote-delivery':
        from macos_remote_delivery import exercise_remote

        exercise_remote(app, root, state, out, proc, fixture, wait, ui, shot)
    else:
        exercise_control(ready, home, out, proc, ui, shot, wait, app, scope)

finally:
    transport_log.terminate()
    try:
        transport_log.wait(timeout=5)
    except subprocess.TimeoutExpired:
        transport_log.kill()
        transport_log.wait()
    if proc and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
    if fixture.poll() is None:
        fixture.stdin.write('{"cmd":"quit"}\n')
        fixture.stdin.flush()
        try:
            fixture.wait(timeout=10)
        except subprocess.TimeoutExpired:
            fixture.kill()

    # Copy only task-owned diagnostics, never the host user's state.
    (out / 'state-files.txt').write_text("\n".join(str(p.relative_to(state)) for p in state.rglob('*') if p.is_file()))
    for p in state.rglob('*.jsonl'):
        if 'telemetry' in p.parts or 'logs' in p.parts:
            dest = out / 'diagnostics' / p.relative_to(state)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(p, dest)
    if (workspace.parent / 'requests.jsonl').exists():
        shutil.copyfile(workspace.parent / 'requests.jsonl', out / 'requests.jsonl')

    for p in root.glob('*.json*'):
        if p.name != 'requests.jsonl':
            shutil.copyfile(p, out / p.name)
    for p in root.glob('*.stderr'):
        shutil.copyfile(p, out / p.name)
    for p in state.glob('codex-active-index/*.json'):
        shutil.copyfile(p, out / ('index-' + p.name))
