#!/usr/bin/env python3
"""Task-owned isolated Codex app-server fixture for Velune Mac takeover acceptance."""

import argparse
import http.server
import json
import os
import pathlib
import queue
import re
import sqlite3
import subprocess
import sys
import threading
import time

parser = argparse.ArgumentParser()
parser.add_argument('--codex-home', required=True, type=pathlib.Path)
parser.add_argument('--workspace', required=True, type=pathlib.Path)
parser.add_argument('--mode', choices=('socket', 'stdio'), required=True)
parser.add_argument('--socket', type=pathlib.Path)
parser.add_argument('--resume-target')
args = parser.parse_args()
home = args.codex_home.resolve()
workspace = args.workspace.resolve()
if os.environ.get('GITHUB_ACTIONS') != 'true':
    raise SystemExit('This fixture requires a GitHub macOS runner.')
root = workspace.parent
runner_temp = pathlib.Path(os.environ['RUNNER_TEMP']).resolve()
if root not in (runner_temp / 'ci-control', runner_temp / 'ci-remote') or home != root / 'state/harness-user/.codex' or workspace != root / 'workspace':
    raise SystemExit('CODEX_HOME and workspace must belong to the isolated session-control fixture.')
if not home.is_dir() or not workspace.is_dir():
    raise SystemExit('隔离 CODEX_HOME 或 task-owned workspace 不存在')

blocked = threading.Event()
blocked.set()
entered = threading.Event()
request_count = 0


class Provider(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        global request_count
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        request_count += 1
        with (workspace.parent / 'requests.jsonl').open('a') as log:
            log.write(json.dumps({'time': time.time(), 'body': body}) + '\n')
        text = json.dumps(body, ensure_ascii=False)
        if 'BLOCK_FOR_ACCEPTANCE' in text:
            entered.set()
            blocked.wait(300)
        tools = body.get('tools') or []
        names = [tool.get('name') for tool in tools if isinstance(tool, dict)]
        if 'SYNTHETIC_ASYNC_QUESTION' in text and 'request_user_input_async' in names:
            item = {
                'type': 'function_call',
                'id': f'fixture-call-{request_count}',
                'call_id': f'fixture-call-{request_count}',
                'name': 'request_user_input_async',
                'arguments': json.dumps(
                    {
                        'questions': [
                            {'title': 'Synthetic async question: which fixture color?', 'options': ['Blue', 'Amber']}
                        ]
                    }
                ),
            }
        else:
            item = {
                'type': 'message',
                'id': f'fixture-msg-{request_count}',
                'status': 'completed',
                'role': 'assistant',
                'phase': 'final_answer',
                'content': [
                    {'type': 'output_text', 'text': 'fixture reply: queued message completed', 'annotations': []}
                ],
            }
        response = {
            'id': f'fixture-response-{request_count}',
            'object': 'response',
            'status': 'completed',
            'model': body.get('model', 'gpt-6.1-sol'),
            'output': [item],
            'usage': {'input_tokens': 12, 'output_tokens': 8, 'total_tokens': 20},
        }
        events = [
            {
                'type': 'response.created',
                'response': {'id': response['id'], 'object': 'response', 'status': 'in_progress', 'output': []},
            },
            {'type': 'response.output_item.added', 'output_index': 0, 'item': item},
            {'type': 'response.output_item.done', 'output_index': 0, 'item': item},
            {'type': 'response.completed', 'response': response},
        ]
        data = ''.join('event: ' + e['type'] + '\ndata: ' + json.dumps(e) + '\n\n' for e in events).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


provider = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
threading.Thread(target=provider.serve_forever, daemon=True).start()
config = home / 'config.toml'
current = config.read_text() if config.exists() else ''
if 'model_provider = "velune_takeover_fixture"' in current:
    current = re.sub(
        r'(?m)^base_url = "http://127\.0\.0\.1:\d+/v1"$',
        f'base_url = "http://127.0.0.1:{provider.server_port}/v1"',
        current,
    )
    config.write_text(current)
else:
    with config.open('a') as f:
        f.write(
            f'''\nmodel = "gpt-6.1-sol"\nmodel_provider = "velune_takeover_fixture"\nmodel_reasoning_effort = "low"\napproval_policy = "on-request"\nsandbox_mode = "read-only"\n[model_providers.velune_takeover_fixture]\nname = "Velune takeover isolated fixture"\nbase_url = "http://127.0.0.1:{provider.server_port}/v1"\nwire_api = "responses"\nexperimental_bearer_token = "fixture-token-only"\nrequires_openai_auth = false\n[features]\nresponses_websockets = false\nresponses_websockets_v2 = false\nplugins = false\napps = false\n'''
        )

binary = pathlib.Path(os.environ['CI_CODEX'])
env = dict(
    os.environ,
    HOME=str(home.parent),
    CODEX_HOME=str(home),
    OPENAI_API_KEY='fixture-unused',
    NO_PROXY='localhost,127.0.0.1,::1',
)
command = [str(binary), 'app-server']
if args.mode == 'socket':
    if not args.socket or not args.socket.is_absolute():
        raise SystemExit('socket path must be absolute')
    command += ['--listen', 'unix://' + str(args.socket)]
owner = subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
transport = owner
if args.mode == 'socket':
    deadline = time.monotonic() + 15
    while not args.socket.exists() and time.monotonic() < deadline:
        time.sleep(0.1)
    if not args.socket.exists():
        raise SystemExit('Codex app-server did not create the isolated socket')
    bridge = pathlib.Path.cwd() / 'packages/agent-runtime/resources/codex_socket_rpc.py'
    transport = subprocess.Popen(
        [sys.executable, str(bridge), str(args.socket)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
messages = queue.Queue()
notifications = []


def read_output():
    for line in transport.stdout:
        try:
            message = json.loads(line)
            if 'method' in message and 'id' not in message:
                notifications.append(message)
            messages.put(message)
        except (ValueError, UnicodeDecodeError):
            pass


threading.Thread(target=read_output, daemon=True).start()
seq = 0


def send(payload):
    transport.stdin.write((json.dumps({'jsonrpc': '2.0', **payload}) + '\n').encode())
    transport.stdin.flush()


def call(method, params):
    global seq
    seq += 1
    ident = seq
    send({'id': ident, 'method': method, 'params': params})
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        msg = messages.get(timeout=max(0.1, deadline - time.monotonic()))
        if msg.get('id') == ident:
            if 'error' in msg:
                raise RuntimeError(json.dumps(msg['error']))
            return msg['result']
    raise TimeoutError(method)


call(
    'initialize',
    {'clientInfo': {'name': 'velune-takeover-task-fixture', 'version': '1'}, 'capabilities': {'experimentalApi': True}},
)
send({'method': 'initialized', 'params': {}})
threads = {}


def make(label):
    # The actual CLI's paginated history was observed with a nonempty preview.
    output = subprocess.run(
        [
            str(binary),
            'exec',
            '--json',
            '--skip-git-repo-check',
            '-C',
            str(workspace),
            'Fixture: ' + label + ' (isolated takeover acceptance seed)',
        ],
        env=env,
        stdin=subprocess.DEVNULL,
        text=True,
        capture_output=True,
        timeout=60,
    )
    (workspace.parent / (label + '-exec.jsonl')).write_text(output.stdout)
    (workspace.parent / (label + '-exec.stderr')).write_text(output.stderr)
    output.check_returncode()
    started = next(json.loads(line) for line in output.stdout.splitlines() if '"thread.started"' in line)
    tid = started['thread_id']
    threads[label] = tid
    thread = call('thread/resume', {'threadId': tid})['thread']
    (workspace.parent / (label + '-read.json')).write_text(json.dumps(thread, indent=2))
    return tid


def observe_independent_reader(params):
    # Same independent app-server transport and client identity as Velune's
    # history client, sharing only the isolated native home. Read-only RPC.
    with (workspace.parent / 'native-stdio.stderr').open('w') as stderr:
        reader = subprocess.Popen(
            [str(binary), 'app-server'],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=stderr,
            text=True,
            bufsize=1,
        )
        output = queue.Queue()

        def read():
            for line in reader.stdout:
                try:
                    output.put(json.loads(line))
                except ValueError:
                    pass

        threading.Thread(target=read, daemon=True).start()

        def request(ident, method, arguments):
            reader.stdin.write(
                json.dumps({'jsonrpc': '2.0', 'id': ident, 'method': method, 'params': arguments}) + '\n'
            )
            reader.stdin.flush()
            while True:
                result = output.get(timeout=15)
                if result.get('id') == ident:
                    return result

        try:
            response = request(
                1,
                'initialize',
                {
                    'clientInfo': {'name': 'velune', 'version': '0.1.0-beta.1'},
                    'capabilities': {'experimentalApi': True},
                },
            )
            reader.stdin.write('{"jsonrpc":"2.0","method":"initialized","params":{}}\n')
            reader.stdin.flush()
            listed = request(2, 'thread/list', params)
            indexed = request(3, 'thread/list', dict(params, useStateDbOnly=True))
            target = request(4, 'thread/read', {'threadId': threads['SOCKET-TARGET'], 'includeTurns': False})
            (workspace.parent / 'native-stdio.json').write_text(
                json.dumps({'initialize': response, 'list': listed, 'indexed': indexed, 'read': target}, indent=2)
            )
        except (OSError, queue.Empty) as error:
            (workspace.parent / 'native-stdio-error.json').write_text(json.dumps({'error': str(error)}))
        finally:
            reader.terminate()
            try:
                reader.wait(timeout=5)
            except subprocess.TimeoutExpired:
                reader.kill()
                reader.wait()


try:
    # Two locked conversations per owner make the destructive confirmation meaningful.
    if args.resume_target:
        thread = call('thread/resume', {'threadId': args.resume_target})['thread']
        threads[args.mode.upper() + '-TARGET'] = thread['id']
    else:
        make(args.mode.upper() + '-TARGET')
    make('FIXTURE-OTHER-SESSION')
    params = {
        'limit': 100,
        'archived': False,
        'modelProviders': [],
        'sourceKinds': [
            'cli',
            'vscode',
            'exec',
            'appServer',
            'subAgent',
            'subAgentReview',
            'subAgentCompact',
            'subAgentThreadSpawn',
            'subAgentOther',
            'unknown',
        ],
        'sortKey': 'updated_at',
        'sortDirection': 'desc',
    }
    listing = call('thread/list', params)
    observe_independent_reader(params)
    (workspace.parent / 'native-list.json').write_text(json.dumps(listing, indent=2))
    (workspace.parent / 'native-list-default.json').write_text(
        json.dumps(call('thread/list', {'limit': 100}), indent=2)
    )
    database = next(home.glob('state_*.sqlite'))
    with sqlite3.connect(f'file:{database}?mode=ro', uri=True) as db:
        db.row_factory = sqlite3.Row
        columns = {row[1] for row in db.execute('pragma table_info(threads)')}
        selected = sorted(
            columns
            & {
                'id',
                'source',
                'preview',
                'first_user_message',
                'title',
                'model_provider',
                'archived',
                'cwd',
                'rollout_path',
                'history_mode',
            }
        )
        rows = [dict(row) for row in db.execute('select ' + ','.join(selected) + ' from threads')]
    (workspace.parent / 'native-metadata.json').write_text(json.dumps(rows, indent=2))
    print(
        json.dumps(
            {
                'ready': True,
                'mode': args.mode,
                'pid': owner.pid,
                'codex_home': str(home),
                'threads': threads,
                'socket': str(args.socket) if args.socket else None,
            }
        ),
        flush=True,
    )
    for line in sys.stdin:
        try:
            request = json.loads(line)
            if request.get('cmd') == 'status':
                result = {
                    'requests': request_count,
                    'blocked': not blocked.is_set(),
                    'entered': entered.is_set(),
                    'threads': threads,
                }
            elif request.get('cmd') == 'block_start':
                blocked.clear()
                entered.clear()
                tid = threads[request['label']]
                call('turn/start', {'threadId': tid, 'input': [{'type': 'text', 'text': 'BLOCK_FOR_ACCEPTANCE'}]})
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline and not entered.is_set():
                    time.sleep(0.1)
                result = {'entered': entered.is_set(), 'thread': tid}
            elif request.get('cmd') == 'block_enable':
                blocked.clear()
                entered.clear()
                result = {'enabled': True}
            elif request.get('cmd') == 'block_release':
                blocked.set()
                result = {'released': True}
            elif request.get('cmd') == 'quit':
                print(json.dumps({'ok': True}), flush=True)
                break
            else:
                result = {'error': 'unknown command'}
            print(json.dumps(result), flush=True)
        except Exception as exc:
            print(json.dumps({'error': str(exc)}), flush=True)
finally:
    blocked.set()
    provider.shutdown()
    if transport is not owner and transport.poll() is None:
        transport.terminate()
    if owner.poll() is None:
        owner.terminate()
    try:
        owner.wait(timeout=5)
    except subprocess.TimeoutExpired:
        owner.kill()
        owner.wait()
