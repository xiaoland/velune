#!/usr/bin/env python3
import json
from pathlib import Path
import sys

if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    raise SystemExit(0)

root = Path(__file__).parent
state_file = root / 'synthetic-read-state.json'
management_file = root / 'synthetic-management.json'


def receipt(thread):
    revision, unread = state.get(thread, [0, True])
    return {'revision': f'{revision:04}', 'firstUnread': {'type': 'threadStart'} if unread else None}


def summary(thread):
    return {'id': thread, 'name': management.get(thread, {}).get('name', thread), 'cwd': str(root), 'createdAt': 10,
            'updatedAt': 20, 'historyMode': 'paginated', 'readState': receipt(thread)}


def reply(response):
    print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], **response}), flush=True)


for line in sys.stdin:
    msg = json.loads(line)
    if 'id' not in msg:
        continue
    method = msg['method']
    params = msg.get('params', {})
    thread = params.get('threadId')
    state = json.loads(state_file.read_text()) if state_file.exists() else {}
    management = json.loads(management_file.read_text()) if management_file.exists() else {}
    if method == 'initialize':
        result = {}
    elif method == 'project/list':
        result = {'data': [], 'nextCursor': None}
    elif method == 'thread/list':
        if (root / 'fail-management-list').exists():
            reply({'error': {'code': -32603, 'message': 'Synthetic list failure'}})
            continue
        ids = ['thread-archive'] + [f'thread-{i}' for i in range(6)]
        rows = [summary(key) for key in ids if not management.get(key, {}).get('deleted')
                and management.get(key, {}).get('archived', key == 'thread-archive') == bool(params.get('archived'))]
        result = {'data': rows, 'nextCursor': None}
    elif method == 'thread/read':
        result = {'thread': summary(thread), 'readState': receipt(thread)}
    elif method in ('thread/items/list', 'thread/turns/list'):
        result = {'data': [], 'nextCursor': None}
    elif method == 'thread/readState/update':
        if params['expectedRevision'] != receipt(thread)['revision']:
            reply({'error': {'code': -32600, 'message': 'Stale revision',
                             'data': {'reason': 'readStateConflict'}}})
            continue
        revision, _ = state.get(thread, [0, True])
        state[thread] = [revision + 1, params['operation']['type'] == 'unread']
        state_file.write_text(json.dumps(state))
        if (root / 'omit-read-state-receipt').exists():
            reply({'result': {}})
            continue
        result = {'readState': receipt(thread)}
    elif method == 'thread/delete':
        with (root / 'synthetic-delete-calls').open('a') as log:
            log.write(thread + '\n')
        if thread == 'thread-1' and (root / 'reject-management-delete').exists():
            reply({'error': {'code': -32600, 'message': 'Synthetic delete rejection'}})
            continue
        management.setdefault(thread, {})['deleted'] = True
        management_file.write_text(json.dumps(management))
        if (root / 'fail-list-after-delete').exists():
            (root / 'fail-management-list').touch()
        result = {}
    elif method in ('thread/archive', 'thread/unarchive'):
        management.setdefault(thread, {})['archived'] = method == 'thread/archive'
        management_file.write_text(json.dumps(management))
        if (root / 'fail-list-after-archive').exists():
            (root / 'fail-management-list').touch()
        result = {}
    elif method == 'thread/name/set':
        management.setdefault(thread, {})['name'] = params['name']
        management_file.write_text(json.dumps(management))
        (root / 'fail-management-list').touch()
        result = {}
    else:
        raise AssertionError(f'unexpected synthetic RPC: {method}')
    reply({'result': result})
