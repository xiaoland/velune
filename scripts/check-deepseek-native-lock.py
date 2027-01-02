"""Observe a real DeepSeek Harness writer and its lock with no account."""

import http.server
import json
import os
import pathlib
import queue
import subprocess
import sys
import tempfile
import threading
import time

from macos_identity import validate_bundle

out = pathlib.Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
app = pathlib.Path(sys.argv[2]).resolve()
validate_bundle(app, purpose='development')
binary = pathlib.Path(sys.argv[3]).resolve()
temporary = tempfile.TemporaryDirectory(prefix='velune-deepseek-lock-')
root = pathlib.Path(temporary.name)
home = root / 'dsh-home'
workspace = root / 'workspace'
home.mkdir(parents=True)
workspace.mkdir()


class Provider(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        with (out / 'deepseek-api.jsonl').open('a') as log:
            log.write(json.dumps(request) + '\n')
        data = []
        for delta, finish in [({'role': 'assistant', 'content': 'Fixture reply'}, None), ({}, 'stop')]:
            data.append(
                'data: '
                + json.dumps(
                    {
                        'id': 'chatcmpl-fixture',
                        'object': 'chat.completion.chunk',
                        'created': int(time.time()),
                        'model': 'fixture-model',
                        'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}],
                    }
                )
                + '\n\n'
            )
        data.append('data: [DONE]\n\n')
        body = ''.join(data).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
threading.Thread(target=server.serve_forever, daemon=True).start()
patch = root / 'fixture.patch.json'
patch.write_text(
    json.dumps(
        [
            {
                'id': 'llm-pi-ai',
                'config': {
                    'providers': {
                        'fixture': {
                            'api': 'openai-completions',
                            'baseURL': f'http://127.0.0.1:{server.server_port}/v1',
                            'apiKeyEnv': 'CI_DSH_FIXTURE_KEY',
                            'models': [
                                {
                                    'id': 'fixture-model',
                                    'name': 'Fixture Model',
                                    'contextWindow': 8192,
                                    'maxTokens': 1024,
                                }
                            ],
                        }
                    }
                },
            },
            {'id': 'acp', 'config': {'provider': 'fixture', 'model': 'fixture-model'}},
            {'id': 'session-persistence-jsonl', 'config': {'root': str(home / 'sessions'), 'compression': 'none'}},
        ]
    )
)
env = {key: os.environ[key] for key in ('PATH', 'LANG', 'LC_ALL') if key in os.environ}
env.update(HOME=str(root), DSH_HOME=str(home), CI_DSH_FIXTURE_KEY='fixture-only', NO_PROXY='127.0.0.1,localhost')
version = subprocess.run([str(binary), '--version'], env=env, text=True, capture_output=True, timeout=25)
(out / 'deepseek-version.txt').write_text(version.stdout + version.stderr)
version.check_returncode()
owner = subprocess.Popen(
    [str(binary), '--profile', 'acp', '--patch', str(patch)],
    cwd=workspace,
    env=env,
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=(out / 'deepseek-stderr.log').open('w'),
    text=True,
    bufsize=1,
)
messages = queue.Queue()


def reader():
    for line in owner.stdout:
        with (out / 'deepseek-rpc.jsonl').open('a') as log:
            log.write(line)
        try:
            messages.put(json.loads(line))
        except ValueError:
            pass


threading.Thread(target=reader, daemon=True).start()
seq = 0


def rpc(method, params, seconds=45):
    global seq
    seq += 1
    owner.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': seq, 'method': method, 'params': params}) + '\n')
    owner.stdin.flush()
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        msg = messages.get(timeout=max(0.1, deadline - time.monotonic()))
        if msg.get('id') == seq and 'method' not in msg:
            if 'error' in msg:
                raise RuntimeError(str(msg['error']))
            return msg['result']
        if 'method' in msg and 'id' in msg:
            owner.stdin.write(
                json.dumps(
                    {
                        'jsonrpc': '2.0',
                        'id': msg['id'],
                        'error': {'code': -32601, 'message': 'fixture client does not authorize tools'},
                    }
                )
                + '\n'
            )
            owner.stdin.flush()
    raise TimeoutError(method)


def probe(directory):
    observation = subprocess.run(
        [sys.executable, 'packages/agent-runtime/resources/control_probe.py'],
        input=json.dumps({'kind': 'deepseek', 'path': str(directory)}),
        text=True,
        capture_output=True,
        check=True,
    )
    lsof = subprocess.run(['/usr/sbin/lsof', '-t', str(directory / 'session.lock')], text=True, capture_output=True)
    return {'probe': json.loads(observation.stdout), 'pids': [int(p) for p in lsof.stdout.splitlines() if p.isdigit()]}


try:
    handshake = rpc(
        'initialize',
        {'protocolVersion': 1, 'clientInfo': {'name': 'ci-isolated-fixture', 'version': '1'}, 'clientCapabilities': {}},
    )
    session = rpc('session/new', {'cwd': str(workspace), 'mcpServers': []})
    sid = session['sessionId']
    (out / 'deepseek-session.json').write_text(
        json.dumps({'pid': owner.pid, 'session': session, 'handshake': handshake}, indent=2)
    )
    completed = rpc(
        'session/prompt', {'sessionId': sid, 'prompt': [{'type': 'text', 'text': 'DeepSeek isolated lock fixture'}]}, 60
    )
    assert completed['stopReason'] == 'end_turn' and (out / 'deepseek-api.jsonl').is_file(), completed
    locator = next(app.rglob('huihua_sessions.mts'))
    located = subprocess.run(
        ['node', str(locator)],
        input=json.dumps(
            {
                'operation': 'locate',
                'provider': 'deepseek',
                'home': str(home),
                'roots': [str(home / 'sessions')],
                'nativeId': sid,
            }
        ),
        text=True,
        capture_output=True,
        timeout=20,
    )
    (out / 'deepseek-locate.json').write_text(located.stdout + '\n' + located.stderr)
    located.check_returncode()
    directory = pathlib.Path(json.loads(located.stdout)['path']).parent
    before = probe(directory)
    (out / 'deepseek-lock-before.json').write_text(json.dumps(before, indent=2))
    assert before['probe'] == 'heldElsewhere' and owner.pid in before['pids'], before
    rpc('session/close', {'sessionId': sid})
    after = probe(directory)
    (out / 'deepseek-lock-after.json').write_text(json.dumps(after, indent=2))
    assert after['probe'] == 'available' and not after['pids'], after
    print(json.dumps({'session': sid, 'before': before, 'after': after}), flush=True)
finally:
    if owner.poll() is None:
        owner.terminate()
        try:
            owner.wait(timeout=10)
        except subprocess.TimeoutExpired:
            owner.kill()
            owner.wait()
    server.shutdown()
    temporary.cleanup()
