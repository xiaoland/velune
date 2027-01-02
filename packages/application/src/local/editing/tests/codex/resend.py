#!/usr/bin/env python3
"""Persistent native history for consecutive in-place replacements."""
import json
import os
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
    if not path.exists():
        # An imported context is published as a native rollout before the first
        # thread/resume. Project that rollout without changing its ownership.
        rollout = next(Path(os.environ['CODEX_HOME']).glob(f'sessions/**/rollout-*-{thread}.jsonl'))
        turns = []
        for line in rollout.read_text().splitlines():
            record = json.loads(line)
            payload = record['payload']
            if record['type'] == 'session_meta':
                meta = payload
            elif record['type'] == 'event_msg':
                if payload['type'] == 'task_started':
                    turns.append({'id':payload['turn_id'],'status':'completed','items':[]})
                elif payload['type'] == 'item_completed':
                    item = payload['item']
                    if item['type'] == 'UserMessage':
                        item['type'] = 'userMessage'
                        item['content'] = [dict(block, type=block['type'].lower()) for block in item['content']]
                    elif item['type'] == 'AgentMessage':
                        item = {'type':'agentMessage','id':item['id'],
                                'text':''.join(block.get('text','') for block in item['content']),
                                'phase':'final_answer'}
                    turns[-1]['items'].append(item)
        return {'id':thread,'cwd':meta['cwd'],'path':str(rollout),'historyMode':'paginated',
                'modelProvider':meta['model_provider'],'model':'synthetic',
                'status':{'type':'idle'},'turns':turns}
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
            if (root / 'fork-outcome').exists():
                if item['type'] == 'userMessage':
                    response = {'type':'message','id':item['id'],'role':'user',
                                'content':[{'type':'input_text','text':block['text']} for block in item['content']]}
                else:
                    response = {'type':'message','id':item['id'],'role':'assistant',
                                'content':[{'type':'output_text','text':item['text']}]}
                records.append({'type':'response_item','payload':response})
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
        if (root / 'revert-outcome').exists() and (root / 'revert-outcome').read_text() == 'unknown-provider' and method == 'thread/read' and params.get('includeTurns') is False:
            thread.pop('modelProvider', None)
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
    elif method == 'thread/backgroundTerminals/list':
        result = {'data': [], 'nextCursor': None}
    elif method == 'config/read':
        result = {'config': {'model_provider': 'openai', 'model': 'synthetic'}}
        if (root / 'revert-outcome').exists() and (root / 'revert-outcome').read_text() == 'unknown-default':
            result = {'config': {}}
    elif method == 'model/list':
        result = {'data': [{'model': 'synthetic', 'displayName': 'Synthetic'}], 'nextCursor': None}
    elif method == 'turn/start':
        thread = read_thread(thread_id)
        turn_id = str(uuid.uuid4())
        user = {'id': str(uuid.uuid4()), 'type': 'userMessage', 'content': params['input']}
        legacy = thread['historyMode'] == 'legacy' and (root / 'legacy-live').exists()
        failed = (root / 'failed').exists()
        turn = {'id': turn_id, 'status': 'failed' if failed else 'completed', 'items': [user]}
        if failed:
            turn['error'] = {'message': '401 Unauthorized', 'codexErrorInfo': {'httpConnectionFailed': {'httpStatusCode': 401}}}
        else:
            turn['items'].append({'id': str(uuid.uuid4()), 'type': 'agentMessage', 'text': 'answer', 'phase': 'final_answer'})
        if (root / 'managed-history-test').exists():
            turn['effort'] = params.get('effort')
        if legacy:
            turn['status'] = 'inProgress'
            turn['items'] = [dict(user, id='history-user-' + turn_id)]
        thread['turns'].append(turn)
        write_thread(thread)
        send({'id': request['id'], 'result': {'turn': {'id': turn_id, 'status': 'inProgress'}}})
        notify('thread/status/changed', {'threadId': thread_id, 'status': {'type': 'active'}})
        notify('turn/started', {'threadId': thread_id, 'turn': {'id': turn_id}})
        if legacy:
            notify('item/started', {'threadId': thread_id, 'turnId': turn_id, 'item': user})
            notify('item/completed', {'threadId': thread_id, 'turnId': turn_id, 'item': user})
            continue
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
    elif method == 'turn/interrupt':
        thread = read_thread(thread_id)
        turn = thread['turns'][-1]
        turn['status'] = 'interrupted'
        write_thread(thread)
        send({'id': request['id'], 'result': {}})
        notify('thread/status/changed', {'threadId': thread_id, 'status': {'type': 'idle'}})
        notify('turn/completed', {'threadId': thread_id, 'turn': dict(turn, items=[], itemsView='notLoaded')})
        continue
    elif method == 'thread/fork':
        source = read_thread(params['threadId'])
        mode_path = root / 'fork-outcome'
        mode = mode_path.read_text() if mode_path.exists() else 'native'
        (root / 'fork-attempt').write_text(params['lastTurnId'])
        if mode.startswith('reject:'):
            send({'id':request['id'],'error':{'code':int(mode.split(':')[1]),
                'message':'thread/fork only supports paginated threads'}})
            continue
        boundary = next(i for i, turn in enumerate(source['turns']) if turn['id'] == params['lastTurnId'])
        copy = dict(source, id=str(uuid.uuid4()), turns=source['turns'][:boundary+1])
        write_thread(copy)
        if mode == 'unknown':
            sys.stderr.write('\x1b[31m{"code":-32000,"message":"fork unconfirmed"}\x1b[0m\n')
            send({'id':request['id'],'error':{'code':-32000,'message':'fork unconfirmed'}})
            continue
        result = {'thread':copy}
    elif method == 'thread/revert' and (root / 'revert-outcome').exists():
        thread = read_thread(params['threadId'])
        boundary = next(i for i, turn in enumerate(thread['turns']) if turn['id'] == params['beforeTurnId'])
        thread['turns'] = thread['turns'][:boundary]
        write_thread(thread)
        (root / 'reverted').touch()
        if (root / 'revert-outcome').read_text() == 'indeterminate':
            sys.exit(0)
        result = {'thread': thread}
    elif method == 'thread/revert' and ((root / 'legacy-live').exists() or (root / 'reject-revert').exists()):
        send({'id': request['id'], 'error': {'code': -32600, 'message': 'thread/revert only supports paginated threads'}})
        continue
    send({'id': request['id'], 'result': result})
