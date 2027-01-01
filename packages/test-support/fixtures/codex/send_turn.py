#!/usr/bin/env python3
import json, os, pathlib, sys, threading, time

root = pathlib.Path(__file__).resolve().parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)
assert pathlib.Path.home().resolve() == root / 'home'

def emit(record):
    print(json.dumps(record), flush=True)

def remember_turn(context, submitted):
    if (root / 'persist-turns').exists():
        with (root / ('history-' + context['threadId'] + '.jsonl')).open('a') as records:
            records.write(json.dumps({'id': context['turnId'], 'status': 'completed', 'items': [submitted]}) + '\n')

def release_queued_turn(context, submitted):
    deadline = time.monotonic() + 8
    while not (root / 'release-first-turn').exists():
        if time.monotonic() > deadline:
            return
        time.sleep(0.005)
    remember_turn(context, submitted)
    emit({'method': 'item/completed', 'params': {**context, 'item': submitted}})
    emit({'method': 'turn/completed', 'params': {**context, 'turn': {
        'id': context['turnId'], 'status': 'completed'}}})

history = {'id': 'prior-turn', 'status': 'completed', 'items': [
    {'id': 'prior-user', 'type': 'userMessage', 'content': [{'type': 'text', 'text': 'old question'}]},
    {'id': 'prior-assistant', 'type': 'agentMessage', 'text': 'old answer'},
]}
saved_cwd = root / 'saved-cwd'
cwd = saved_cwd.read_text() if saved_cwd.is_file() else str(root)
paged = (root / 'paged').is_file()
count = int((root / 'paged').read_text()) if paged else 0
send_count = 0
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    method = request['method']
    params = request.get('params', {})
    result = {}
    if method == 'config/read':
        result = {'config': {'model_provider': 'openai'}}
    elif method == 'model/list':
        def model(id, levels, **settings):
            return {'model': id, 'supportedReasoningEfforts': [
                {'reasoningEffort': level} for level in levels], **settings}
        result = {'data': [model('synthetic-model', ['low', 'medium', 'high'], isDefault=True),
                           model('synthetic-median', ['off', 'low', 'high', 'xhigh']),
                           model('synthetic-unsupported', [])], 'nextCursor': None}
    elif method in ('thread/read', 'thread/resume'):
        if method == 'thread/resume' and saved_cwd.is_file():
            assert params['cwd'] == cwd
        result = {'thread': {'id': params['threadId'], 'cwd': cwd, 'name': 'Synthetic',
                             'modelProvider': 'openai', 'historyMode': 'paginated' if paged else 'legacy'}}
        if method == 'thread/read' and params.get('includeTurns'):
            assert not paged
            saved = root / ('history-' + params['threadId'] + '.jsonl')
            turns = [history] if params['threadId'] != 'edited-fork' else []
            if saved.is_file():
                turns += [json.loads(item) for item in saved.read_text().splitlines()]
            result['thread']['turns'] = turns
    elif method == 'thread/backgroundTerminals/list':
        result = {'data': []}
    elif method == 'thread/items/list':
        assert paged
        start = int(params.get('cursor', '0'))
        end = min(start + params['limit'], count)
        result = {'data': [{'turnId': 'prior-turn', 'item':
                            {'id': f'prior-{i}', 'type': 'agentMessage', 'text': f'old answer {i}'}}
                           for i in range(start, end)],
                  'nextCursor': str(end) if end < count else None}
        if start == 0:
            result['data'][0]['item'] = history['items'][0]
    elif method == 'thread/turns/list':
        assert paged
        result = {'data': [{'id': 'prior-turn', 'status': 'completed'}], 'nextCursor': None}
    elif method == 'thread/start':
        with (root / 'created-threads').open('a') as wire:
            wire.write(line)
        thread_id = f'fixture-{os.getpid()}' if os.environ.get('VELUNE_TEST_CODEX_MARKER') else 'edited-fork'
        result = {'thread': {'id': thread_id, 'cwd': cwd, 'modelProvider': 'openai'}}
    elif method == 'thread/fork':
        assert params['threadId'] == 'abcd' and params['ephemeral']
        result = {'thread': {'id': 'side-thread', 'cwd': cwd}}
    elif method == 'turn/steer':
        if marker := os.environ.get('VELUNE_TEST_CODEX_MARKER'):
            pathlib.Path(marker).with_name('steer-received').touch()
            emit({'id': request['id'], 'result': {}})
            emit({'method': 'turn/completed', 'params': {'threadId': params['threadId'], 'turn': {
                'id': params['expectedTurnId'], 'status': 'completed'}}})
            continue
    elif method == 'turn/start':
        if marker := os.environ.get('VELUNE_TEST_CODEX_MARKER'):
            pathlib.Path(marker).touch()
        send_count += 1
        with (root / 'turns.jsonl').open('a') as wire:
            wire.write(line)
        suffix = '' if send_count == 1 else f'-{send_count}'
        turn_id = 'new-turn' + suffix
        context = {'threadId': params['threadId'], 'turnId': turn_id}
        result = {'turn': {'id': turn_id}}
        side = params['threadId'] == 'side-thread'
        if side:
            emit({'id': request['id'], 'result': result})
        emit({'method': 'turn/started', 'params': {**context, 'turn': {'id': turn_id}}})
        submitted = {'id': 'new-user' + suffix, 'type': 'userMessage', 'content': params['input']}
        if params['input'][0].get('text') == 'hold echo for queue':
            emit({'id': request['id'], 'result': result})
            threading.Thread(target=release_queued_turn, args=(context, submitted), daemon=True).start()
            continue
        emit({'method': 'item/completed', 'params': {**context, 'item': submitted}})
        if params['input'][0].get('text') == 'hold conversation open':
            emit({'id': request['id'], 'result': result})
            continue
        if side:
            deadline = time.monotonic() + 8
            while not (root / 'release-side-reply').exists():
                if time.monotonic() >= deadline:
                    sys.exit(2)
                time.sleep(0.005)
            emit({'method': 'item/completed', 'params': {**context, 'item': {
                'id': 'side-reply', 'type': 'agentMessage', 'text': 'side answer'}}})
        remember_turn(context, submitted)
        emit({'method': 'turn/completed', 'params': {**context, 'turn': {
            'id': turn_id, 'status': 'completed'}}})
        if side:
            continue
    emit({'id': request['id'], 'result': result})
