#!/usr/bin/env python3
"""Run with the installed runtime-support dependencies and synthetic histories."""
import argparse
import json
import shutil
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument('--runtime-support', type=Path, default=ROOT / 'build-output/runtime-support')
args = parser.parse_args()
modules = args.runtime_support.resolve() / 'node_modules'
if not (modules / 'huihua').is_dir():
    parser.error('Install runtime support or specify --runtime-support')
with tempfile.TemporaryDirectory(prefix='velune-deepseek-') as directory:
    root = Path(directory)
    (root / 'node_modules').symlink_to(modules, target_is_directory=True)
    helper = root / 'huihua_sessions.mts'
    shutil.copyfile(ROOT / 'packages/agent-runtime/resources' / helper.name, helper)
    sessions = root / 'sessions'

    def invoke(operation, *, failure=None, **options):
        request = dict(provider='deepseek', operation=operation, home=str(root),
                       roots=[str(sessions)], **options)
        result = subprocess.run(['node', str(helper)], input=json.dumps(request), text=True,
                                check=True, capture_output=True)
        response = json.loads(result.stdout)
        if failure:
            assert response['error']['code'] == failure
            assert 'private-token' not in result.stdout + result.stderr
        else:
            assert 'error' not in response, response
        return response

    def put(path, identity):
        path.parent.mkdir(parents=True, exist_ok=True)
        rows = [dict(type='session', version=0, id=identity, cwd='/example',
                     createdAt='2026-12-20T10:00:00.000Z'),
                dict(type='user/message', data=dict(id='u', content=[dict(type='text', text=identity)]),
                     time='2026-12-20T10:00:01.000Z'),
                dict(type='assistant/message', data=dict(message=dict(id='a', content=[
                     dict(type='text', text='private-payload' * 10000)])), time='2026-12-20T10:00:03.000Z')]
        path.write_text(''.join(json.dumps(row) + '\n' for row in rows))

    selected = sessions / 'one/session.jsonl'
    put(selected, 'selected')
    other = sessions / 'two/session.jsonl'
    put(other, 'other')
    rows = invoke('index')['entries']
    assert {entry['nativeId'] for entry in rows} == {'selected', 'other'}
    assert all('messages' not in row and 'title' not in row for row in rows)
    ref = next(row for row in rows if row['nativeId'] == 'selected')
    assert 'nativePin' not in ref
    store = root / 'storages/workspace.json'
    store.parent.mkdir()
    def save(ids):
        store.write_text(json.dumps(dict(unit=dict(name='workspace', version=2),
                                         **{'global': dict(pinnedSessionIds=ids)})))
    save(['selected'])
    pins = {row['nativeId']: row.get('nativePin') for row in invoke('index')['entries']}
    assert pins == {'selected': True, 'other': None}
    invoke('set_pin', nativeId='selected', pinned=False, failure='workspace_pin_failed')

    class Workspace(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            assert self.path == '/?token=private-token'
            self.send_response(303)
            self.send_header('Set-Cookie', 'session=isolated; HttpOnly')
            self.end_headers()

        def do_POST(self):
            assert self.headers['Cookie'] == 'session=isolated'
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            assert body['payload']['args']['request']['sessionId'] == 'selected'
            assert body['method'] == 'workspace/unpinSession' and self.path == '/api/' + body['method']
            if self.server.commit:
                save([])
            self.send_response(200)
            self.end_headers()
            self.wfile.write(json.dumps(dict(type='server-response', rpcId=body['rpcId'],
                result=dict(ok=True, value=dict(pinnedSessionIds=[])))).encode())

    connection = root / 'velune-web-url'
    connection.touch(mode=0o600)
    with HTTPServer(('127.0.0.1', 0), Workspace) as server:
        connection.write_text(f'http://127.0.0.1:{server.server_port}/?token=private-token')
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        server.commit = False
        invoke('set_pin', nativeId='selected', pinned=False, failure='pin_unconfirmed')
        server.commit = True
        assert invoke('set_pin', nativeId='selected', pinned=False)['changed']
        assert not invoke('set_pin', nativeId='selected', pinned=False)['changed']
        server.shutdown()
        thread.join()
    connection.chmod(0o644)
    invoke('set_pin', nativeId='selected', pinned=True, failure='workspace_pin_failed')
    assert all(row['nativePin'] is False for row in invoke('index')['entries'])
    # A newly conflicting unrelated generation would fail a second full discovery.
    shutil.copyfile(other, other.with_suffix('.jsonl.zstd'))
    page = invoke('summaries', nativeIds=['selected'], paths={'selected': ref['path']})
    assert not page['failures'] and len(page['sessions']) == 1, page.get('failures')
    assert 'private-payload' not in json.dumps(page)
    assert page['observations']['selected']['revision'] == ref['revision']
    other.with_suffix('.jsonl.zstd').unlink()
    detail = invoke('read', nativeId='selected')
    assert detail['summary'] == page['sessions'][0]
    assert detail['summary']['title']['text'] == 'selected'
    assert invoke('read', nativeId='selected', knownRevision=detail['revision'])['unchanged']
    with selected.open('a') as handle:
        handle.write(json.dumps(dict(type='turn/end', time='2026-12-20T10:00:04.000Z')) + '\n')
    assert invoke('read', nativeId='selected', knownRevision=detail['revision'])['revision'] != detail['revision']
    outside = root / 'outside/session.jsonl'
    put(outside, 'outside')
    assert not invoke('summaries', nativeIds=['outside'], paths={'outside':str(outside)})['sessions']
print('PASS DeepSeek workspace pins, page isolation, summary parity, file replacement detection and source confinement')
