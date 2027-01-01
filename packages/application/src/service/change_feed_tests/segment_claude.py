#!/usr/bin/env python3
"""Synthetic stream-json agent that retains the imported prefix and gates each turn."""
import datetime
import json
import os
import pathlib
import re
import sys
import time
import uuid

root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('2.1.286 (Claude Code)')
    sys.exit(0)


def emit(value):
    print(json.dumps(value), flush=True)


for line in sys.stdin:
    record = json.loads(line)
    if record['type'] == 'control_request':
        emit({'type': 'control_response', 'response': {
            'subtype': 'success', 'request_id': record['request_id'],
            'response': {'models': [], 'mcpServers': [], 'errors': {}, 'session_state': 'idle'},
        }})
        continue
    if record['type'] != 'user':
        continue
    session = record['session_id']
    cwd = str(pathlib.Path.cwd())
    directory = pathlib.Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects' / re.sub(r'[^a-zA-Z0-9]', '-', cwd)
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / (session + '.jsonl')
    parent = None
    if path.exists():
        for row in path.read_text().splitlines():
            value = json.loads(row)
            if value.get('type') in ('user', 'assistant'):
                parent = value.get('uuid')
    now = datetime.datetime.now(datetime.timezone.utc).isoformat()
    user = {'type': 'user', 'uuid': record['uuid'], 'parentUuid': parent,
            'sessionId': session, 'cwd': cwd, 'timestamp': now, 'message': record['message']}
    prompt = record['message']['content'][0]['text']
    assistant = {'type': 'assistant', 'uuid': str(uuid.uuid4()), 'parentUuid': user['uuid'],
                 'sessionId': session, 'session_id': session, 'cwd': cwd, 'timestamp': now,
                 'message': {'role': 'assistant', 'id': str(uuid.uuid4()), 'stop_reason': 'end_turn',
                             'content': [{'type': 'text', 'text': 'reply to ' + prompt}]}}
    with path.open('a') as history:
        history.write(json.dumps(user) + '\n')
    lifecycle = {'type': 'command_lifecycle', 'command_uuid': record['uuid'], 'session_id': session}
    emit(dict(lifecycle, state='started'))
    (root / ('started-' + prompt)).touch()
    deadline = time.monotonic() + 12
    while not (root / ('release-' + prompt)).exists():
        if time.monotonic() >= deadline:
            sys.exit(2)
        time.sleep(0.01)
    with path.open('a') as history:
        history.write(json.dumps(assistant) + '\n')
    emit(assistant)
    emit({'type': 'result', 'subtype': 'success', 'is_error': False,
          'user_message_uuid': record['uuid'], 'session_id': session})
    emit(dict(lifecycle, state='completed'))
    emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'})
