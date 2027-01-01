#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys
import time

root = Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    raise SystemExit(0)

source_thread = '00000000-0000-7000-8000-000000000040'
fork_thread = '00000000-0000-7000-8000-000000000041'
thread = source_thread
prompts = root / 'prompts.json'
calls = root / 'history-calls'
active = root / 'active-turn'
external_reply = root / 'external-final-reply'
rollout = root / 'rollout.jsonl'
provider_file = root / 'thread-provider'
thread_provider = provider_file.read_text().strip() if provider_file.exists() else 'openai'

def usage(number):
    total = {'inputTokens': number * 10, 'outputTokens': number * 2}
    last = {'inputTokens': 55, 'outputTokens': 3}
    return {'total': total, 'last': last, 'modelContextWindow': 1000}

def persist_usage(number):
    def keys(values):
        return {'input_tokens': values['inputTokens'], 'output_tokens': values['outputTokens']}
    sample = usage(number)
    rollout.write_text(json.dumps({'type': 'event_msg', 'payload': {'type': 'token_count',
        'info': {'last_token_usage': keys(sample['last']), 'total_token_usage': keys(sample['total']),
                 'model_context_window': sample['modelContextWindow']}}}) + '\n')

if not rollout.exists():
    persist_usage(400)

def snapshot():
    name = root / 'fork-name'
    title = name.read_text() if thread == fork_thread and name.exists() else 'Paged Codex'
    return {'id': thread, 'historyMode': 'paginated', 'name': title,
            'createdAt': 10, 'updatedAt': 20, 'source': 'cli',
            'cwd': str(root), 'modelProvider': thread_provider, 'path': str(rollout),
            'status': {'type': 'active', 'activeFlags': []} if active.exists() else {'type': 'idle'}}

def emit(value):
    print(json.dumps({'jsonrpc': '2.0', **value}), flush=True)

def log(name):
    with calls.open('a') as stream:
        stream.write(name + '\n')

def update(method, **params):
    emit({'method': method, 'params': {'threadId': thread, **params}})

for line in sys.stdin:
    message = json.loads(line)
    if 'id' not in message:
        continue
    method = message['method']
    params = message.get('params') or {}
    thread = (params.get('threadId') or source_thread) if (root / 'allow-native-fork').exists() else source_thread
    turn_log = root / ('fork-turns.json' if thread == fork_thread else 'turns.json')
    saved = json.loads(prompts.read_text()) if prompts.exists() else []
    numbers = json.loads(turn_log.read_text()) if turn_log.exists() else list(range(1, 401))
    count = len(numbers)
    active_turn = active.read_text() if active.exists() else None
    result = {}
    if method == 'config/read':
        result = {'config': {'model_provider': 'openai', 'model': 'model-a'}}
    elif method == 'thread/list':
        result = {'data': [] if params.get('archived') else [snapshot()], 'nextCursor': None}
    elif method == 'model/list':
        result = {'data': [
            {'model': name, 'displayName': name, 'isDefault': name == 'model-a',
             'supportedReasoningEfforts': [{'reasoningEffort': 'low'}, {'reasoningEffort': 'high'}]}
            for name in ('model-a', 'model-b')], 'nextCursor': None}
    elif method in ('thread/resume', 'thread/read'):
        if method == 'thread/read' and (root / 'observe-info-reads').exists():
            log('metadata')
        assert params.get('includeTurns') is not True
        if method == 'thread/resume':
            assert params.get('excludeTurns') is True
            if provider_file.exists():
                assert params.get('modelProvider') in (None, thread_provider)
        # The native resume contract restores the thread's last model unless the
        # caller explicitly overrides it.
        model = params.get('model') or next(
            (prompt['model'] for prompt in reversed(saved) if prompt.get('model')), 'model-a')
        result = {'thread': snapshot(), 'model': model, 'modelProvider': thread_provider}
    elif method == 'thread/turns/list':
        if (root / 'count-page-reads').exists():
            with (root / 'page-reads').open('a') as stream:
                stream.write('read\n')
        if params.get('sortDirection') == 'desc':
            cursor = int(params.get('cursor') or count)
            limit = min(int(params.get('limit', 1)), cursor)
            turns = reversed(numbers[cursor - limit:cursor])
            next_cursor = str(cursor - limit) if cursor > limit else None
        else:
            log('full-turns')
            turns = numbers
            next_cursor = None
        result = {'data': [{'id': str(number), 'status': 'inProgress' if str(number) == active_turn else 'completed'} for number in turns],
                  'nextCursor': next_cursor}
    elif method == 'thread/items/list':
        if (root / 'hold-items').exists():
            (root / 'reader-pid').write_text(str(os.getpid()))
            deadline = time.monotonic() + 10
            while (root / 'hold-items').exists() and time.monotonic() < deadline:
                time.sleep(.01)
        selected = params.get('turnId')
        if selected is None:
            log('full-items')
        items = [int(selected)] if selected else numbers
        result = {'data': [{'turnId': str(number), 'item': {
            'type': 'userMessage', 'id': f'native-user-{number}',
            'content': (saved[number - 401]['input'] if number > 400 else
                        [{'type': 'text', 'text': f'User turn {number}'}]),
        }} for number in items], 'nextCursor': None}
        if items and numbers[-1] in items and external_reply.exists():
            result['data'].append({'turnId': str(numbers[-1]), 'item': {
                'type': 'agentMessage', 'id': 'external-final', 'text': external_reply.read_text(),
            }})
    elif method == 'turn/interrupt':
        if active_turn:
            active.unlink()
            emit({'id': message['id'], 'result': result})
            update('turn/completed', turn={'id': active_turn, 'status': 'interrupted'})
            continue
    elif method == 'thread/fork' and (root / 'allow-native-fork').exists():
        assert thread == source_thread
        assert params.get('excludeTurns') is True
        assert params.get('modelProvider') in (None, thread_provider)
        (root / 'fork-options.json').write_text(json.dumps(params))
        keep = numbers.index(int(params['lastTurnId'])) + 1
        (root / 'fork-turns.json').write_text(json.dumps(numbers[:keep]))
        thread = fork_thread
        result = {'thread': snapshot(), 'model': params.get('model') or 'model-a', 'modelProvider': thread_provider}
    elif method == 'thread/name/set' and thread == fork_thread and (root / 'allow-native-fork').exists():
        (root / 'fork-name').write_text(params['name'])
    elif method == 'thread/revert':
        keep = numbers.index(int(params['beforeTurnId']))
        turn_log.write_text(json.dumps(numbers[:keep]))
        result = {'thread': snapshot()}
    elif method == 'turn/start':
        number = 401 + len(saved)
        prompts.write_text(json.dumps([*saved, params]))
        obstruction = root / 'block-unarchive'
        if obstruction.exists():
            Path(obstruction.read_text()).mkdir(exist_ok=True)
        turn_log.write_text(json.dumps([*numbers, number]))
        held = any(item.get('text') == 'hold synthetic turn for an older edit' for item in params['input'])
        if held:
            active.write_text(str(number))
        result = {'turn': {'id': str(number)}}
        emit({'id': message['id'], 'result': result})
        update('turn/started', turn={'id': str(number)})
        update('item/completed', turnId=str(number), item={'type': 'userMessage',
               'id': f'native-user-{number}', 'content': params['input']})
        persist_usage(number)
        update('thread/tokenUsage/updated', turnId=str(number), tokenUsage=usage(number))
        if not held:
            update('turn/completed', turn={'id': str(number), 'status': 'completed'})
        continue
    elif method in ('initialize', 'project/list', 'thread/backgroundTerminals/list'):
        result = {'data': [], 'nextCursor': None}
    else:
        raise AssertionError(message)
    emit({'id': message['id'], 'result': result})
