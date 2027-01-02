#!/usr/bin/env python3
import argparse
import base64
import json
import os
import plistlib
import re
import runpy
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from contextlib import ExitStack, nullcontext
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from build_lock import FileLock
from build_source import digest
from macos_identity import ROOT, app_bundle_path, require_gui_location, validate_bundle
from macos_session_control import run_session_control
from macos_signing import signing_identity


def offline_command(root, executable, flags, hidden_paths=(), data_root=None):
    system_tmp = Path(subprocess.check_output(
        ['/usr/bin/getconf', 'DARWIN_USER_TEMP_DIR'], text=True).strip()).resolve()
    replacements = '^' + re.escape(str(system_tmp / 'TemporaryItems')) + r'/NSIRD_Velune[^/]*(/|$)'
    hidden = ' '.join(f'(subpath {json.dumps(str(path))})' for path in (
        Path.home() / '.velune', Path('/Applications/Velune.app'), *hidden_paths))
    listeners = {'--check-device-settings': 'evidence', '--check-wave3a-tools': 'library-mcp/ipc'}
    sockets = ' '.join(
        f'(allow network-bind network-inbound (local unix-socket (subpath {json.dumps(str((root / folder).resolve()))})))'
        for flag, folder in listeners.items() if flag in flags)
    writable = ' '.join(f'(subpath {json.dumps(str(path.resolve()))})'
                        for path in (root, data_root) if path is not None)
    policy = f'''(version 1)
        (allow default)
        (deny network*)
        (allow network-bind network-inbound (local ip "localhost:*"))
        (allow network-outbound (remote ip "localhost:*"))
        {sockets}
        (deny file-write*)
        (allow file-write* {writable} (literal "/dev/null"))
        (allow file-write* (regex #{json.dumps(replacements)}))
        (deny file-read* {hidden})
    '''
    return ['/usr/bin/sandbox-exec', '-p', policy, str(executable), *flags]


def sandbox_fixture(lifetime, workspace_check=False, harness_import=False, credential_check=False,
                    directories=('existing project',)):
    entry = ROOT / 'packages/agent-runtime/resources/remote_bootstrap.py'
    bootstrap_source = runpy.run_path(str(entry))["program"]()

    class Sandbox(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, payload):
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps(payload).encode())

        def status(self):
            status = {'state': self.server.state, 'bootstrap_ready': True, 'resources_ready': True}
            if harness_import:
                status['capabilities'] = {'interactive_stdio': True}
            self.reply(status)

        def do_GET(self):
            if credential_check and self.headers.get('Authorization') != 'Bearer synthetic-native-check':
                return self.send_error(401)
            if self.path == '/v1/sandboxes' and credential_check:
                return self.reply({'sandboxes': [
                    {'id': 'native-check', 'state': 'running'},
                    {'id': 'build-box', 'state': 'hibernated'},
                ]})
            if self.path != '/v1/sandboxes/native-check/status':
                return self.send_error(404)
            self.status()

        def do_POST(self):
            body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
            action = self.path.removeprefix('/v1/sandboxes/native-check/')
            if harness_import and action == 'exec':
                argv = json.loads(body)['argv']
                if argv[:2] == ['python3', '-c']:
                    output = json.dumps([{
                        'familyId': 'antigravity', 'binary': '/usr/local/bin/agy',
                        'nodeBinary': '', 'agentDirectory': '/home/sandbox/.gemini',
                    }]).encode()
                elif argv == ['/usr/local/bin/agy', '--version']:
                    output = b'1.6.2'
                else:
                    return self.reply({'exit_code': 1})
                return self.reply({'exit_code': 0, 'stdout_base64': base64.b64encode(output).decode()})
            if workspace_check and action == 'exec':
                return self.workspace_operation(json.loads(body))
            if self.headers.get('Authorization') != 'Bearer synthetic-native-check':
                return self.send_error(401)
            if action not in ('configure', 'start', 'stop', 'restart'):
                return self.send_error(404)
            if action != 'configure':
                self.server.state = 'hibernated' if action == 'stop' else 'running'
            self.status()

        def workspace_operation(self, body):
            argv = body['argv']
            if argv[:2] == ['python3', '-c'] and argv[3:] == ['/workspace']:
                output = json.dumps(self.server.directories).encode()
            elif argv == ['git', 'clone', '--branch', 'release/v1', '--',
                          'https://example.invalid/team/repo.git', '/workspace/checkout']:
                self.server.directories.append('checkout')
                output = b''
            elif body.get('stdin_base64'):
                framed = base64.b64decode(body['stdin_base64'])
                if not framed.startswith(bootstrap_source):
                    return self.reply({'exit_code': 1})
                frame = framed.removeprefix(bootstrap_source)
                length, _, data = frame.partition(b'\n')
                request = json.loads(data[:int(length)])
                if request.get('operation') != 'mkdir' or request.get('path') != '/workspace/new project':
                    return self.reply({'exit_code': 1})
                self.server.directories.append('new project')
                output = b''
            else:
                return self.reply({'exit_code': 1})
            self.reply({'exit_code': 0, 'stdout_base64': base64.b64encode(output).decode()})

    server = ThreadingHTTPServer(('127.0.0.1', 0), Sandbox)
    server.state = 'running'
    server.directories = list(directories)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    lifetime.callback(server.server_close)
    lifetime.callback(thread.join)
    lifetime.callback(server.shutdown)
    return f'http://127.0.0.1:{server.server_port}'


def cloudflare_cli_fixture(root, env):
    tools = root / 'cloudflare-cli'
    tools.mkdir()
    mode = tools / 'state'
    mode.write_text('missing')
    for name, script in {
        'npm': '''
[ "$*" = 'ci --no-audit --no-fund' ]
''',
        'wrangler': r'''
case "$1" in
    --version) echo 4.119.0 ;;
    whoami)
        [ "$(/bin/cat "$VELUNE_CHECK_CLOUDFLARE_CLI_STATE")" = ready ] || exit 1
        echo '| Velune Native Check | aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa |'
        ;;
    deploy)
        [ "$*" = 'deploy --secrets-file /dev/stdin' ] || exit 2
        /usr/bin/grep -q '"name": "unavailable-worker"' wrangler.jsonc || exit 2
        /bin/cat "$3" >/dev/null
        printf '%s\n' 'Building container image for unavailable-worker'
        printf '\033[31m%s\033[0m\n' '✘ [ERROR] Cloudflare API request failed.' >&2
        printf '%s\n' '  POST /workers/scripts/unavailable-worker/versions' \
            '  Container image exceeds the account size limit [code: 10004]' >&2
        exit 1
        ;;
    *) exit 2 ;;
esac
''',
        'docker': '''
[ "$*" = 'info --format {{.ServerVersion}}' ] || exit 2
[ "$(/bin/cat "$VELUNE_CHECK_CLOUDFLARE_CLI_STATE")" = ready ] || exit 1
echo 28.5.1
''',
    }.items():
        binary = tools / name
        binary.write_text('#!/bin/sh\n' + script)
        binary.chmod(0o700)
    env['PATH'] = f"{tools}:{env.get('PATH', os.defpath)}"
    env['VELUNE_CHECK_CLOUDFLARE_CLI_STATE'] = str(mode)


def workspace_cage_fixture(root):
    root.mkdir()
    paths = [root / name for name in ('source one', 'source two', 'extra', 'new', 'silent mount')]
    for path in paths:
        path.mkdir()
        (path / 'source.txt').write_text('keep this file\n')
    (root / 'approval').touch()
    (root / 'projects.json').write_text(json.dumps([
        {'path': str(paths[0]), 'name': 'Existing Project', 'folders': [str(path) for path in paths[:2]]},
    ]))
    cage = root / 'cage'
    cage.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path

root = Path(__file__).parent
inventory = root / 'projects.json'
projects = json.loads(inventory.read_text())
args = sys.argv[1:]
data = {}
status = 'completed'
if args == ['agent', 'capabilities']:
    data['operations'] = [
        {'name': 'project.' + verb, 'mutates': True} for verb in ('save', 'remove', 'refresh')
    ]
elif args == ['agent', 'request', 'GET', '/api/mobile/cli/projects']:
    data['body'] = {'projects': projects}
elif args[:2] == ['agent', 'call'] and args[3:] == ['--input', '-']:
    body = json.load(sys.stdin)
    with (root / 'mutations').open('a') as log:
        print(args[2], file=log)
    if args[2] == 'project.save':
        if (root / 'failure').exists():
            status = 'failed'
        elif (root / 'approval').exists():
            status = 'user_action_required'
        else:
            selected = body.get('workspace', body['folders'][0])
            projects = [project for project in projects if project['path'] != selected]
            projects.append({'path': body['folders'][0], 'name': body['name'], 'folders': body['folders']})
    elif args[2] == 'project.refresh':
        assert body == {}
        for project in projects:
            if project['name'] == 'Edited Project':
                project['name'] = 'Refreshed Project'
    elif args[2] == 'project.remove':
        projects = [project for project in projects if project['path'] != body['workspace']]
    else:
        sys.exit(2)
    inventory.write_text(json.dumps(projects))
else:
    sys.exit(2)
print(json.dumps({'protocol': 1, 'status': status, 'data': data}))
""")
    cage.chmod(0o700)
    return str(root)


def prepare_claude_continuation(root, evidence, path, lifetime, editing):
    binary = shutil.which('claude', path=path)
    if not binary:
        raise SystemExit('Claude continuation checks require Claude Code on PATH')
    config = root / 'claude'
    project = (root / 'project').resolve()
    project.mkdir()
    source = str(uuid.uuid4())
    directory = config / 'projects' / (''.join(c if c.isascii() and c.isalnum() else '-' for c in str(project)))
    directory.mkdir(parents=True)
    rows = []

    def record(role, parent, **fields):
        identity = str(uuid.uuid4())
        rows.append(dict(type=role, uuid=identity, parentUuid=parent, isSidechain=False,
                         sessionId=source, cwd=str(project), timestamp='2026-11-01T00:00:00.000Z',
                         version='2.1.327', userType='external', **fields))
        return identity

    def message(role, parent, value, **fields):
        body = dict(id='msg_' + uuid.uuid4().hex, role=role, content=[dict(type='text', text=value)])
        if role == 'assistant':
            body.update(type='message', model='claude-sonnet-4-6', stop_reason='end_turn',
                        usage=dict(input_tokens=10, output_tokens=5))
        return record(role, parent, message=body, **fields)

    selected = message('user', None, 'oldest fork prompt')
    old_reply = message('assistant', selected, 'oldest fork reply')
    retained_parent = old_reply
    if editing:
        selected = message('user', old_reply, 'old edit prompt')
        retained_parent = message('assistant', selected, 'old edit reply')
    retained = message('user', retained_parent, 'retained later prompt')
    retained_reply = message('assistant', retained, 'retained later reply')
    compact = record('system', None, subtype='compact_boundary', logicalParentUuid=retained_reply,
                     compactMetadata=dict(trigger='manual', preTokens=300, postTokens=30))
    summary = message('user', compact, 'new compact summary', isCompactSummary=True)
    keep = [retained, retained_reply]
    rows[-2]['compactMetadata'].update(preservedMessages=dict(anchorUuid=summary, uuids=keep, allUuids=keep),
                                       preservedSegment=dict(anchorUuid=summary, headUuid=retained, tailUuid=retained_reply))
    latest = message('user', summary, 'later prompt after compact')
    message('assistant', latest, 'later reply after compact')
    archive = directory / (source + '.jsonl')
    archive.write_text(''.join(json.dumps(row) + '\n' for row in rows))
    archive_digest = digest(archive)
    requests = []
    roles = []
    rejected = []
    prompt = 'edited historical message' if editing else 'first message after fork'
    reply = 'edited reply received' if editing else 'fork reply received'
    markers = ['oldest fork prompt', 'oldest fork reply', 'old edit prompt', 'old edit reply',
               'new compact summary', 'retained later prompt', 'retained later reply',
               'later prompt after compact', 'later reply after compact', prompt]

    class Messages(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            if not self.path.split('?')[0].endswith('/messages'):
                rejected.append(self.path.split('?')[0])
                self.send_error(400)
                return
            captured = []
            for message in request['messages']:
                content = json.dumps(message['content'])
                captured.extend((message['role'], marker) for marker in markers if marker in content)
            requests.append([marker for _, marker in captured])
            roles.append([role for role, _ in captured])
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            events = [
                ('message_start', dict(message=dict(id='msg_' + uuid.uuid4().hex, type='message', role='assistant',
                    model=request['model'], content=[], stop_reason=None, usage=dict(input_tokens=10, output_tokens=1)))),
                ('content_block_start', dict(index=0, content_block=dict(type='text', text=''))),
                ('content_block_delta', dict(index=0, delta=dict(type='text_delta', text=reply))),
                ('content_block_stop', dict(index=0)),
                ('message_delta', dict(delta=dict(stop_reason='end_turn', stop_sequence=None), usage=dict(output_tokens=5))),
                ('message_stop', {}),
            ]
            for kind, fields in events:
                self.wfile.write(f'event: {kind}\ndata: {json.dumps(dict(type=kind, **fields))}\n\n'.encode())
            self.wfile.flush()

    server = ThreadingHTTPServer(('127.0.0.1', 0), Messages)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    lifetime.callback(server.server_close)
    lifetime.callback(server.shutdown)
    (evidence / 'fixture.json').write_text(json.dumps(dict(
        binary=binary, agentDirectory=str(config), cwd=str(project), sourceID='claude-check:' + source,
        userID=selected, endpoint=f'http://127.0.0.1:{server.server_port}/v1')))

    def verify(output, success):
        intact = digest(archive) == archive_digest
        (output / 'loopback.json').write_text(json.dumps(dict(originalUnchanged=intact, requests=requests,
                                                            roles=roles, rejectedPaths=rejected), indent=2))
        if success:
            assert intact, 'continuation changed the original native archive'
            assert requests == [['oldest fork prompt', 'oldest fork reply', prompt]], requests
            assert roles == [['user', 'assistant', 'user']], roles

    return verify


WORKSPACE_CHECKS = {
    'wave3a-tools': ['--check-wave3a-tools'],
    'appkit-bootstrap': ['--check-appkit-bootstrap'],
    'analytics-e2e': ['--check-analytics-e2e'],
    'sidebar-shortcut': ['--check-sidebar-shortcut'],
    'sidebar-shortcut-custom': ['--check-sidebar-shortcut', '--sidebar-shortcut-custom'],
    'restart-shutdown': ['--check-restart-shutdown'],
    'quit-refusal': ['--check-quit-refusal'],
    'workspace-screenshots': ['--check-sidebar-toolbar', '--workspace-screenshots'],
    'workspace': ['--check-message-experience', '--experience-window-lifecycle-only'],
    'list-keys-capture': ['--capture-list-keyboard'],
    'list-reveal': ['--check-list-reveal'],
    'session-inbox': ['--check-session-inbox'],
    'fork-tree': ['--check-fork-tree'],
    'content-target': ['--check-composer-ownership', '--composer-check-content-target'],
    'native-draft': ['--check-codex-window', '--check-native-draft'],
    'composer-controls': ['--check-composer-controls'],
    'composer-slash': ['--check-composer-controls', '--check-composer-slash'],
    'composer-execution-icon': ['--check-composer-controls', '--check-execution-icon'],
    'composer-wings': ['--check-composer-controls', '--check-composer-wings'],
    'composer-visual': ['--check-composer-controls', '--check-visual-states'],
    'composer-group-presentation': ['--check-composer-ownership', '--composer-check-tab-state'],
    'execution-pickers': ['--check-execution-pickers'],
    'message-editor-visual': ['--check-composer-controls', '--check-editor-visual', '--editor-visual-matrix'],
    'cohub-composer': ['--check-cohub-ui', '--cohub-composer-only'],
    'cohub-registration': ['--check-cohub-ui', '--cohub-registration-only'],
    'cohub-sdk-settings': ['--check-cohub-ui', '--cohub-sdk-settings-only'],
    'runtime-interaction': ['--check-runtime-interactions'],
    'runtime-resolution': ['--check-message-experience', '--experience-runtime-resolution-only'],
    'native-row-order': ['--check-message-experience', '--experience-native-row-order-only'],
    'change-review': ['--check-background-tasks'],
    'side-chat': ['--check-native-side-chat'],
    'xurl-copy': ['--check-xurl-copy'],
    'new-tab': ['--check-new-tab'],
}


def main():
    parser = argparse.ArgumentParser(description='Run production native composer checks in an owned background-only copy.')
    parser.add_argument('check', choices=['composer', 'editor', 'runtime-editor', 'runtime-workspaces', 'device-settings', 'wave4-settings', 'cohub-ui', 'usage-info', 'history-window', 'codex-window', 'model-auto-compaction', 'fork', 'fork-send', 'claude-compact-edit', 'queued-editor', 'queue-withdrawal', 'owner-events', 'archived', 'palette-ime', 'palette-search', 'pagination', 'restored-tab-titles', 'mark-read-evidence', 'mark-read-common', 'continuation', 'targets', 'tabs', 'ownership', 'geometry', 'controls', 'background', 'experience', 'appearance-zoom', 'aggregated-list', 'recovery', 'compaction', 'sidebar', 'provider-analytics', 'background-notifications', 'notification-navigation', 'sidebar-toolbar', 'pane-headers', 'outgoing-submissions', 'late-send-echo', 'mac-busy-gate', 'transcript', 'shell-motion', 'dock-focus', 'telemetry-shutdown', 'problem-journal', 'file-links', 'requests', 'interactions', 'drag-provider', 'typography', 'admission', 'navigation', 'group-creation', 'project-library', 'session-control', 'remote-delivery', *WORKSPACE_CHECKS])
    parser.add_argument('--app', type=Path, default=app_bundle_path(ROOT, 'dev'))
    parser.add_argument('--output', type=Path, help='create this new evidence directory exclusively')
    parser.add_argument('--dark', action='store_true')
    parser.add_argument('--offline', action='store_true', help='sandbox the native process with synthetic loopback and private writes only')
    parser.add_argument('--list-eval', choices=['baseline', 'candidate'], help='measure the synthetic aggregate sidebar')
    parser.add_argument('--list-eval-samples', type=int, choices=[20, 40], default=40)
    parser.add_argument('--list-eval-window', action='store_true', help='show only the nonactivating synthetic panel')
    parser.add_argument('--skip-mixed-project-fold', action='store_true',
                        help='skip the mixed single-device and cross-device collapse case in list-reveal')
    parser.add_argument('--child-activity', action='store_true', help='check only the child conversation activity row')
    parser.add_argument('--child-open', action='store_true', help='check targeted child history on the headless request harness')
    parser.add_argument('--first-turn-interruption', choices=['before-publication', 'before-promotion', 'saved-promotion', 'normal'],
                        help='cold-read the headless request harness after interrupting its first turn')
    args = parser.parse_args()
    if args.skip_mixed_project_fold and args.check != 'list-reveal':
        parser.error('--skip-mixed-project-fold requires the list-reveal check')
    if args.list_eval or args.list_eval_window:
        if args.check != 'aggregated-list' or not args.list_eval:
            parser.error('--list-eval and --list-eval-window require the aggregated-list check')
        args.offline = True
    if args.check in ('list-keys-capture', 'pane-headers', 'project-library', 'wave4-settings', 'mark-read-evidence', 'mark-read-common', 'restored-tab-titles'):
        args.offline = True
    if args.offline and args.check == 'quit-refusal':
        # The check sandboxes its quit helper itself; macOS refuses a nested sandbox_apply.
        parser.error('quit-refusal 自己用 sandbox-exec 隔离退出 helper，不能再套 --offline 沙箱')
    if args.child_activity and args.check != 'background-notifications':
        parser.error('--child-activity requires background-notifications')
    if args.child_open and args.check != 'ownership':
        parser.error('--child-open requires ownership')
    if args.first_turn_interruption:
        if args.check != 'requests':
            parser.error('--first-turn-interruption requires requests')
        args.offline = True
    started = time.monotonic()
    started_at = time.time()
    app = args.app.resolve()
    if args.output is None:
        scenario = 'macos-' + args.check + ('-dark' if args.dark else '')
        directory = ROOT / 'build-output/checks' / scenario
        directory.mkdir(parents=True, exist_ok=True)
        output = Path(tempfile.mkdtemp(prefix='run-', dir=directory))
    else:
        try:
            args.output.mkdir(mode=0o700, parents=True)
        except OSError as error:
            parser.error(f'--output: {error}')
        output = args.output.resolve()
    print('Evidence:', output, flush=True)
    receipt = {'check': args.check, 'sourceApp': str(app), 'offlineSandbox': args.offline,
               'realModelCalls': 0, 'backgroundOnly': not (args.list_eval_window or args.check == 'list-keys-capture'), 'startedAt': started_at, 'phases': []}
    try:
        run_check(args, app, output, receipt, started)
    except BaseException as error:
        receipt['error'] = type(error).__name__
        receipt['exitCode'] = receipt.get('exitCode') or 1
        raise
    finally:
        receipt['finishedAt'] = time.time()
        receipt['elapsedSeconds'] = time.monotonic() - started
        (output / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
    for phase in receipt['phases']:
        print((output / phase['log']).read_text(), end='')
    return receipt['exitCode']


def run_check(args, app, output, receipt, started):
    if args.check in ('session-control', 'remote-delivery'):
        return run_session_control(app, output, receipt)
    with tempfile.TemporaryDirectory(prefix='velune-native-composer-', dir='/tmp') as temporary, ExitStack() as lifetime:
        root = Path(temporary)
        copied = root / 'Check.app'
        local = app == app_bundle_path(ROOT, 'dev').resolve()
        with FileLock(ROOT / 'build-output/build-state/locks/macos.lock') if local else nullcontext():
            context = validate_bundle(app, purpose='development')
            copy_flag = '-cR' if app.stat().st_dev == root.stat().st_dev else '-R'
            subprocess.run(['/bin/cp', copy_flag, str(app), str(copied)], check=True)
        # Hash the exact snapshot before changing its launch policy and signature.
        receipt['executableSHA256'] = digest(copied / 'Contents/MacOS' / context['executable'])
        library = copied / 'Contents/Frameworks/libvelune_bindings.dylib'
        if library.exists():
            receipt['bindingsSHA256'] = digest(library)
        receipt['runtimeApp'] = str(copied)
        info_path = copied / 'Contents/Info.plist'
        info = plistlib.loads(info_path.read_bytes())
        shows_fixture = args.list_eval_window or args.check == 'list-keys-capture'
        info['LSUIElement' if shows_fixture else 'LSBackgroundOnly'] = True
        info_path.write_bytes(plistlib.dumps(info))
        signer = signing_identity(os.environ)
        result = subprocess.run(['/usr/bin/codesign', '--force', '--timestamp=none', '--sign', signer, str(copied)],
                                capture_output=True, text=True)
        if result.returncode:
            raise ValueError("Mac 验收副本签名失败")
        validate_bundle(copied, purpose='development')
        executable = copied / 'Contents/MacOS' / context['executable']
        require_gui_location(executable, root)
        receipt['backgroundExecutableSHA256'] = digest(executable)
        private_home = root / 'user'; private_home.mkdir(mode=0o700)
        private_tmp = root / 'tmp'; private_tmp.mkdir(mode=0o700)
        env = {key: os.environ[key] for key in ['PATH', 'LANG', 'LC_ALL'] if key in os.environ}
        # Python helpers can outlive the app briefly; bytecode writes would race the temporary cleanup.
        env['PYTHONDONTWRITEBYTECODE'] = '1'
        env['PATH'] = str(Path(sys.executable).resolve().parent) + os.pathsep + env.get('PATH', os.defpath)
        evidence = root / 'evidence'; evidence.mkdir(mode=0o700)
        env.update(HOME=str(private_home), CFFIXED_USER_HOME=str(private_home), TMPDIR=str(private_tmp) + '/', TMP=str(private_tmp), TEMP=str(private_tmp), VELUNE_HOME=str(root.resolve() / 'state'), VELUNE_CHECK_OUTPUT=str(evidence),
                   VELUNE_CONTINUATION_CHECK_HOME=str(root / 'continuation'), VELUNE_COMPOSER_CHECK_HOME=str(root / 'targets'),
                   VELUNE_EXPERIENCE_CHECK_HOME=str(evidence),
                   CODEX_HOME=str(root / 'codex'), PI_CODING_AGENT_DIR=str(root / 'pi'), CLAUDE_CONFIG_DIR=str(root / 'claude'),
                   XDG_CONFIG_HOME=str(root / 'config'), XDG_DATA_HOME=str(root / 'data'), XDG_CACHE_HOME=str(root / 'cache'))
        if args.list_eval:
            env.update(VELUNE_LIST_EVAL='1', VELUNE_LIST_EVAL_BASELINE=str(int(args.list_eval == 'baseline')),
                       VELUNE_LIST_EVAL_SAMPLES=str(args.list_eval_samples), VELUNE_LIST_EVAL_WINDOW=str(int(args.list_eval_window)))
        if args.check in ('editor', 'restart-shutdown', 'quit-refusal'):
            env['VELUNE_HOME'] = str(evidence / 'state')
        if args.check in ('restart-shutdown', 'quit-refusal'):
            fixture = ROOT / 'packages/application/src/local/restart_resume/fixture.py'
            codex = evidence / 'codex'
            shutil.copyfile(fixture, codex)
            codex.chmod(0o700)
        hidden_paths = []
        if args.check in ('mark-read-common', 'history-window'):
            resources = root / ('mark-read-resources' if args.check == 'mark-read-common' else 'window-resources')
            resources.mkdir()
            fixtures = ROOT / 'packages/test-support/fixtures/cohub'
            node = resources / 'node'
            shutil.copyfile(fixtures / 'python_node.sh', node)
            node.chmod(0o700)
            if args.check == 'mark-read-common':
                shutil.copyfile(fixtures / 'mark_read_history.py', resources / 'cohub_history.mjs')
                codex = resources / 'codex'
                shutil.copyfile(fixtures.parent / 'codex/read_state_rpc.py', codex)
                codex.chmod(0o700)
                env['VELUNE_CHECK_MARK_READ_RESOURCES'] = str(resources)
            else:
                for operation in ('history', 'rpc'):
                    shutil.copyfile(fixtures / f'window_{operation}.py', resources / f'cohub_{operation}.mjs')
                env['VELUNE_CHECK_WINDOW_RESOURCES'] = str(resources)
        if args.check in ('cohub-ui', 'cohub-registration'):
            if args.check == 'cohub-ui':
                env['VELUNE_CHECK_SANDBOX_ENDPOINT'] = sandbox_fixture(lifetime, harness_import=True)
            else:
                resources = root / 'registration-resources'
                resources.mkdir()
                fixture = ROOT / 'packages/test-support/fixtures/cohub/registration_history.py'
                shutil.copyfile(fixture, resources / 'cohub_history.mjs')
                env['VELUNE_CHECK_REGISTRATION_RESOURCES'] = str(resources)
                node = resources / 'node'
                shutil.copyfile(ROOT / 'packages/test-support/fixtures/cohub/python_node.sh', node)
                node.chmod(0o700)
                env['VELUNE_CHECK_REGISTRATION_NODE'] = str(node)
            env['VELUNE_CHECK_IMPORT_APPEARANCE'] = 'dark' if args.dark else 'light'
            env['VELUNE_CHECK_PYTHON'] = str(Path(sys.executable).resolve())
            if args.offline:
                env['PATH'] = str(Path(sys.executable).resolve().parent) + ':/usr/bin:/bin'
                installations = [Path('/Applications/ChatGPT.app/Contents/Resources/codex-cli')]
                installations.extend(Path(directory) / name
                    for directory in ('/usr/local/bin', '/opt/homebrew/bin')
                    for name in ('pi', 'codex', 'claude', 'dsh', 'cohub', 'agy', 'node'))
                hidden_paths = sorted({path for entry in installations for path in (entry, entry.resolve())})
        if args.check in ('codex-window', 'native-draft'):
            resources = root / 'window-resources'
            resources.mkdir()
            binary = resources / 'codex'
            shutil.copyfile(ROOT / 'packages/test-support/fixtures/codex/window_rpc.py', binary)
            binary.chmod(0o700)
            node = resources / 'node'
            node.write_text("#!/bin/sh\nprintf 'v24.0.0\\n'\n")
            node.chmod(0o700)
            env['VELUNE_CHECK_WINDOW_RESOURCES'] = str(resources)
            if args.check == 'native-draft':
                with sqlite3.connect(resources / '.codex-global-state.sqlite') as database:
                    database.execute('CREATE TABLE settings (scope TEXT, key TEXT, value TEXT)')
                    database.execute('INSERT INTO settings VALUES (?, ?, ?)', (
                        'atom', 'composer-prompt-drafts-v2', json.dumps({
                            'local:00000000-0000-7000-8000-000000000040': {
                                'prompt': '离屏 Codex 原生草稿', 'pullRequestChecks': [],
                            },
                        }),
                    ))
        flags = ['--check-continuation-preparation'] if args.check == 'continuation' else ['--check-composer-ownership', '--composer-check-content-target']
        named_flags = {
            **WORKSPACE_CHECKS,
            'cohub-ui': ['--check-cohub-ui'],
            'usage-info': ['--check-usage-info'],
            'history-window': ['--check-history-window'],
            'codex-window': ['--check-codex-window'],
            'device-settings': ['--check-device-settings'],
            'wave4-settings': ['--check-wave4-settings'],
            'requests': ['--check-conversation-requests', '--check-runtime-choice-commit'],
            'owner-events': ['--check-conversation-requests', '--check-owner-events'],
            'interactions': ['--check-runtime-interactions'],
            'drag-provider': ['--check-message-experience', '--experience-drag-provider-only'],
            'typography': ['--check-message-experience', '--experience-typography-only'],
            'admission': ['--check-message-experience', '--experience-admission-only'],
            'navigation': ['--check-message-experience', '--experience-navigation-only'],
            'group-creation': ['--check-group-creation'],
            'telemetry-shutdown': ['--check-telemetry-shutdown'],
            'problem-journal': ['--check-problem-journal'],
        }
        if args.check in named_flags:
            flags = named_flags[args.check]
            if args.check in ('interactions', 'runtime-interaction') and args.dark:
                flags.append('--interaction-check-dark')
            if args.check in ('composer-visual', 'message-editor-visual', 'composer-group-presentation', 'execution-pickers', 'side-chat') and args.dark:
                flags.append('--editor-check-dark')
        if args.check == 'editor':
            flags = ['--check-message-experience', '--experience-message-editor-offscreen']
            if args.dark:
                flags.append('--editor-check-dark')
        if args.check == 'queued-editor':
            flags = ['--check-queued-message-editor']
            if args.dark:
                flags.append('--queued-editor-dark')
        if args.check == 'runtime-resolution':
            env['VELUNE_CHECK_RESOLUTION_APPEARANCE'] = 'dark' if args.dark else 'light'
            env['PATH'] = str(evidence / 'bin') + ':/usr/bin:/bin'
        if args.check == 'runtime-editor':
            env['VELUNE_CHECK_SANDBOX_ENDPOINT'] = sandbox_fixture(lifetime, workspace_check=True, credential_check=True)
            cloudflare_cli_fixture(root, env)
            flags = ['--check-message-experience', '--experience-runtime-editor-only']
        if args.check == 'runtime-workspaces':
            env['VELUNE_CHECK_SANDBOX_ENDPOINT'] = sandbox_fixture(lifetime, workspace_check=True)
            env['VELUNE_CHECK_REBOUND_SANDBOX_ENDPOINT'] = sandbox_fixture(
                lifetime, workspace_check=True, directories=('existing project', 'checkout'))
            env['VELUNE_CHECK_CAGE_FIXTURE'] = workspace_cage_fixture(root / 'cage-workspaces')
            flags = ['--check-runtime-workspaces']
        if args.check == 'model-auto-compaction':
            flags = ['--check-message-experience', '--experience-model-auto-compaction-only']
        if args.check == 'fork':
            flags = ['--check-message-experience', '--experience-fork-only']
        if args.check == 'archived':
            flags = ['--check-archived-conversations']
            if args.dark:
                flags.append('--archived-check-dark')
        if args.check == 'palette-ime':
            flags = ['--check-palette-ime']
        if args.check == 'palette-search':
            flags = ['--check-palette-search']
        data_root = None
        if args.check == 'restored-tab-titles':
            data_root = Path(lifetime.enter_context(tempfile.TemporaryDirectory(prefix='fixture-', dir=output)))
            env['VELUNE_CHECK_RESTORED_TABS_HOME'] = str(data_root)
            flags = ['--check-restored-tab-titles']
        if args.check == 'pagination':
            flags = ['--check-list-pagination']
        if args.check in ('mark-read-evidence', 'mark-read-common'):
            flags = ['--check-mark-read-evidence']
            if args.check == 'mark-read-common':
                flags.append('--check-mark-read-common')
        if args.check == 'tabs':
            flags = ['--check-composer-ownership', '--composer-check-tab-state']
        if args.check == 'targets':
            flags = ['--check-composer-ownership', '--composer-check-targets']
        if args.check in ('ownership', 'composer'):
            flags = ['--check-composer-ownership']
        if args.check == 'controls':
            flags = ['--check-composer-controls']
        if args.check == 'geometry':
            flags = ['--check-composer-controls', '--check-geometry']
        if args.check in ('background', 'change-review'):
            flags = ['--check-background-tasks']
            if args.dark:
                flags.append('--background-check-dark')
        if args.check == 'experience':
            flags = ['--check-message-experience']
        if args.check == 'appearance-zoom':
            flags = ['--check-message-experience', '--experience-appearance-zoom-only']
            if args.dark:
                flags.append('--appearance-zoom-dark')
        if args.check in ['fork-send', 'claude-compact-edit']:
            editing = args.check == 'claude-compact-edit'
            flag = '--experience-claude-compact-edit-only' if editing else '--experience-fork-send-only'
            flags = ['--check-message-experience', flag]
            verify_claude = prepare_claude_continuation(root, evidence, env.get('PATH', os.defpath), lifetime, editing)
            env.update(CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC='1', DISABLE_AUTOUPDATER='1',
                       HTTP_PROXY='http://127.0.0.1:9', HTTPS_PROXY='http://127.0.0.1:9', NO_PROXY='127.0.0.1,localhost')
        if args.check == 'recovery':
            flags = ['--check-message-experience', '--experience-runtime-recovery-only']
        if args.check == 'compaction':
            flags = ['--check-message-experience', '--experience-compaction-only']
        if args.check == 'background-notifications':
            flags = ['--check-background-notifications']
        if args.check == 'notification-navigation':
            flags = ['--check-notification-navigation']
        if args.child_open:
            flags = ['--check-conversation-requests', '--check-child-open']
        if args.check == 'aggregated-list':
            flags = ['--check-aggregated-list']
        if args.check == 'provider-analytics':
            flags = ['--check-provider-analytics']
        if args.check == 'outgoing-submissions':
            flags = ['--check-outgoing-submissions']
        if args.check == 'mac-busy-gate':
            flags = ['--check-conversation-requests', '--check-mac-busy-gate']
        if args.check == 'late-send-echo':
            flags = ['--check-conversation-requests', '--check-late-send-echo']
        if args.check == 'queue-withdrawal':
            flags = ['--check-conversation-requests', '--check-queue-withdrawal']
        if args.check == 'project-library':
            flags = ['--check-project-library']
        if args.check == 'pane-headers':
            flags = ['--check-pane-headers']
        if args.check == 'sidebar-toolbar':
            flags = ['--check-sidebar-toolbar']
        if args.check == 'transcript':
            flags = ['--check-message-experience', '--experience-native-row-order-only']
        elif args.check == 'shell-motion':
            flags = ['--check-shell-motion']
        if args.check == 'dock-focus':
            flags = ['--check-dock-focus']
        if args.check == 'file-links':
            flags = ['--check-message-experience', '--experience-file-links-only', str(ROOT / 'packages/test-support/fixtures/transcript-markdown.json')]
        if args.check == 'sidebar':
            flags = ['--check-message-experience', '--experience-sidebar-only']
        if args.dark and args.check == 'list-keys-capture':
            flags.append('--editor-check-dark')
        if args.dark and args.check == 'continuation':
            flags.append('--continuation-check-dark')
        if args.child_activity:
            flags.append('--check-child-activity')
            if args.dark:
                flags.append('--child-activity-dark')
        if args.skip_mixed_project_fold:
            flags = [*flags, '--list-reveal-skip-mixed-project-fold']
        if args.first_turn_interruption:
            flags = ['--check-conversation-requests']
            phases = [('initial', [*flags, '--check-first-turn=' + args.first_turn_interruption], 'native.log'),
                      ('reopen', [*flags, '--check-first-turn=reopen'], 'reopen.log')]
        else:
            phases = [('initial', flags, 'native.log')]
        if flags == ['--check-composer-ownership']:
            phases.append(('reopen', ['--check-composer-ownership', '--composer-check-reopen'], 'reopen.log'))
        elif flags == ['--check-message-experience']:
            phases.append(('reopen', ['--check-message-experience', '--experience-reopen'], 'reopen.log'))
        if args.check == 'appkit-bootstrap':
            # Restart in the same private home to check saved language overrides and reset.
            phases += [
                ('zh-TW', flags, 'zh-TW.log'),
                ('en-US', [*flags, '-checkSelectLanguage', 'zh-Hant-TW'], 'en-US.log'),
                ('saved-tw', [*flags, '-checkExpectedLanguage', 'zh-TW', '-checkSelectLanguage', 'en'], 'saved-tw.log'),
                ('saved-en', [*flags, '-checkExpectedLanguage', 'en-US', '-checkSelectLanguage', 'system'], 'saved-en.log'),
                ('system', flags, 'system.log'),
            ]
        for name, phase_flags, log_name in phases:
            language = name if name in ('zh-TW', 'en-US') else 'zh-Hans'
            phase_flags = [*phase_flags, '-AppleLanguages', f'("{language}")']
            phase_started = time.monotonic()
            if name == 'initial':
                receipt['preparationSeconds'] = phase_started - started
            phase = {'name': name, 'arguments': phase_flags, 'log': log_name, 'startedAt': time.time()}
            receipt['phases'].append(phase)
            command = offline_command(root, executable, phase_flags, hidden_paths, data_root) if args.offline else [str(executable), *phase_flags]
            with (output / log_name).open('w') as log:
                child = subprocess.Popen(command, env=env,
                                         cwd=root, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
                phase['pid'] = child.pid
                if name == 'initial':
                    receipt['pid'] = child.pid
                try:
                    phase['exitCode'] = child.wait(timeout=600 if args.list_eval else 180)
                    receipt['exitCode'] = phase['exitCode']
                except BaseException as error:
                    if isinstance(error, subprocess.TimeoutExpired) and os.getenv('GITHUB_ACTIONS') == 'true':
                        subprocess.run(['/usr/bin/sample', str(child.pid), '1', '-file', str(output / f'{name}-timeout.txt')], check=False)
                    os.killpg(child.pid, signal.SIGTERM)
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL); child.wait()
                    phase['exitCode'] = child.returncode
                    phase['error'] = type(error).__name__
                    receipt['exitCode'] = phase['exitCode']
                    raise
                finally:
                    phase['finishedAt'] = time.time()
                    phase['elapsedSeconds'] = time.monotonic() - phase_started
            if receipt['exitCode'] != 0:
                break
        exported = []
        for result in evidence.iterdir():
            if result.is_file() and (result.name in ['acceptance.json', 'render-measurements.json', 'editor-wire.jsonl', 'editor-native.json', 'fixture.json', 'archived-check.json', 'continuation-check.json', 'background-check.json', 'sidebar-check.json', 'provider-analytics-check.json', 'background-notifications-check.json', 'sidebar-toolbar-check.json', 'outgoing-submissions-check.json', 'recovery-check.json'] or result.suffix in ['.png', '.csv', '.txt']):
                shutil.copy2(result, output / result.name)
                exported.append(result.name)
        if args.check in ('editor', 'restart-shutdown', 'quit-refusal'):
            for native_log in (evidence / 'state' / 'logs').glob('*.jsonl'):
                name = args.check + '-core-' + native_log.name
                shutil.copy2(native_log, output / name)
                exported.append(name)
        if args.check == 'native-draft' and receipt['exitCode'] != 0:
            for native_log in (root / 'targets' / 'logs').glob('*.jsonl'):
                name = 'native-draft-core-' + native_log.name
                shutil.copy2(native_log, output / name)
                exported.append(name)
        if args.check in ['fork-send', 'claude-compact-edit']:
            verify_claude(output, receipt['exitCode'] == 0)
            exported.append('loopback.json')
            prefix = 'claude-compact-edit' if args.check == 'claude-compact-edit' else 'fork'
            for native_log in (root / 'state' / 'logs').glob('*.jsonl'):
                name = prefix + '-core-' + native_log.name
                shutil.copy2(native_log, output / name)
                exported.append(name)
        receipt['artifacts'] = sorted(exported)
        if args.check in ['fork-send', 'claude-compact-edit'] and receipt['exitCode'] == 0:
            receipt['loopbackRequests'] = 1


if __name__ == '__main__':
    raise SystemExit(main())
