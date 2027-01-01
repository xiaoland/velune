#!/usr/bin/env python3
"""Persistent native history for consecutive in-place replacements."""
import json
import sys
import uuid
from pathlib import Path

root = Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.180.0')
    sys.exit(0)

thread_id = None

def send(value):
    print(json.dumps(value), flush=True)

def notify(method, params):
    send({'method': method, 'params': params})

def read_thread(thread):
    path = root / (thread + '.json')
    value = json.loads(path.read_text())
    if 'path' not in value:
        write_thread(value)
    return value

def write_thread(thread):
    rollout = root / (thread['id'] + '.jsonl')
    thread['path'] = str(rollout)
    records = [{'type': 'session_meta', 'payload': {'id': thread['id'], 'cwd': thread['cwd']}}]
    managed = (root / 'managed-history-test').exists()
    if managed:
        records[0]['payload']['model_provider'] = thread['modelProvider']
    for turn in thread['turns']:
        records.append({'type': 'event_msg', 'payload': {'type': 'task_started', 'turn_id': turn['id']}})
        records.append({'type': 'turn_context', 'payload': {'turn_id': turn['id'], 'model': thread['model']}})
        if managed:
            records[-1]['payload']['effort'] = turn.get('effort')
        for item in turn['items']:
            records.append({'type': 'event_msg', 'payload': {'type': 'item_completed', 'turn_id': turn['id'], 'item': item}})
        error = turn.get('error')
        if error:
            error = {'message': error['message'], 'codex_error_info': {'http_connection_failed': {'http_status_code': 401}}}
        records.append({'type': 'event_msg', 'payload': {'type': 'task_complete', 'turn_id': turn['id'], 'error': error}})
    rollout.write_text(''.join(json.dumps(record) + '\n' for record in records))
    (root / (thread['id'] + '.json')).write_text(json.dumps(thread))

for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    method = request['method']
    params = request.get('params', {})
    result = {}
    if (root / 'managed-history-test').exists():
        with (root / 'wire.jsonl').open('a') as wire:
            wire.write(json.dumps(request) + '\n')
    if method == 'thread/start':
        thread_id = str(uuid.uuid4())
        thread = {'id': thread_id, 'cwd': str(root), 'historyMode': 'paginated',
                  'modelProvider': 'openai', 'model': 'synthetic', 'turns': [],
                  'status': {'type': 'idle'}}
        if (root / 'managed-history-test').exists():
            thread.update(model=params.get('model') or 'synthetic', modelProvider=params.get('modelProvider') or 'openai')
        write_thread(thread)
        result = {'thread': thread, 'model': thread['model'], 'modelProvider': thread['modelProvider']}
    elif method in ('thread/read', 'thread/resume'):
        thread = read_thread(params['threadId'])
        if method == 'thread/resume':
            thread_id = thread['id']
        result = {'thread': thread, 'model': 'synthetic', 'modelProvider': 'openai'}
        if (root / 'managed-history-test').exists():
            result.update(model=thread['model'], modelProvider=thread['modelProvider'])
    elif method in ('thread/turns/list', 'thread/items/list'):
        turns = read_thread(params['threadId'])['turns']
        if method == 'thread/turns/list':
            data = [dict(turn, items=[], itemsView='notLoaded') for turn in turns]
        else:
            data = [{'turnId': turn['id'], 'item': item} for turn in turns
                    if params.get('turnId') in (None, turn['id'])
                    for item in turn['items']]
        if params.get('sortDirection') == 'desc':
            data.reverse()
        result = {'data': data, 'nextCursor': None, 'backwardsCursor': None}
    elif method == 'config/read':
        result = {'config': {'model_provider': 'openai', 'model': 'synthetic'}}
    elif method == 'model/list':
        result = {'data': [{'model': 'synthetic', 'displayName': 'Synthetic'}], 'nextCursor': None}
    elif method == 'turn/start':
        thread = read_thread(thread_id)
        turn_id = str(uuid.uuid4())
        user = {'id': str(uuid.uuid4()), 'type': 'userMessage', 'content': params['input']}
        failed = (root / 'failed').exists()
        turn = {'id': turn_id, 'status': 'failed' if failed else 'completed', 'items': [user]}
        if failed:
            turn['error'] = {'message': '401 Unauthorized', 'codexErrorInfo': {'httpConnectionFailed': {'httpStatusCode': 401}}}
        else:
            turn['items'].append({'id': str(uuid.uuid4()), 'type': 'agentMessage', 'text': 'answer', 'phase': 'final_answer'})
        if (root / 'managed-history-test').exists():
            turn['effort'] = params.get('effort')
        thread['turns'].append(turn)
        write_thread(thread)
        send({'id': request['id'], 'result': {'turn': {'id': turn_id, 'status': 'inProgress'}}})
        notify('thread/status/changed', {'threadId': thread_id, 'status': {'type': 'active'}})
        notify('turn/started', {'threadId': thread_id, 'turn': {'id': turn_id}})
        for item in turn['items']:
            notify('item/started', {'threadId': thread_id, 'turnId': turn_id, 'item': item})
            notify('item/completed', {'threadId': thread_id, 'turnId': turn_id, 'item': item})
        if failed:
            for attempt in range(1, 6):
                notify('error', {'threadId': thread_id, 'turnId': turn_id, 'willRetry': True,
                                 'error': {'message': f'Reconnecting... {attempt}/5',
                                           'codexErrorInfo': {'responseStreamDisconnected': {'httpStatusCode': 401}}}})
            notify('thread/status/changed', {'threadId': thread_id, 'status': {'type': 'systemError'}})
            notify('error', {'threadId': thread_id, 'turnId': turn_id, 'willRetry': False, 'error': turn['error']})
        else:
            notify('thread/status/changed', {'threadId': thread_id, 'status': {'type': 'idle'}})
        notify('turn/completed', {'threadId': thread_id, 'turn': dict(turn, items=[], itemsView='notLoaded')})
        continue
    send({'id': request['id'], 'result': result})
