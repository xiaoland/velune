#!/usr/bin/env python3
"""Persist Claude journal records for consecutive in-place replacements."""
import json
import sys
import uuid
from pathlib import Path

root = Path(__file__).parent
if '--version' in sys.argv:
    print('2.1.286 (Claude Code)')
    sys.exit(0)


def arg(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


def emit(value):
    print(json.dumps(value), flush=True)


session = arg('--session-id') or arg('--resume')
if session is None:
    session = str(uuid.uuid4())
project = root / 'native' / 'projects' / 'synthetic'
project.mkdir(parents=True, exist_ok=True)
path = project / (session + '.jsonl')
source = project / ((arg('--resume') or session) + '.jsonl')
records = [json.loads(line) for line in source.read_text().splitlines()] if source.exists() else []
if arg('--resume-session-at'):
    boundary = next(i for i, record in enumerate(records) if record['uuid'] == arg('--resume-session-at'))
    records = records[:boundary + 1]


def append(record):
    records.append(record)
    path.write_text(''.join(json.dumps(entry) + '\n' for entry in records))


for line in sys.stdin:
    request = json.loads(line)
    if request['type'] == 'control_request':
        emit({'type': 'control_response', 'response': {'subtype': 'success', 'request_id': request['request_id'],
              'response': {'models': [], 'mcpServers': []}}})
    elif request['type'] == 'user':
        user = dict(request, sessionId=session, cwd=str(root),
                    timestamp='2026-11-01T00:00:00Z', parentUuid=records[-1]['uuid'] if records else None)
        append(user)
        emit(dict(request, isReplay=True))
        failed = (root / 'failed').exists()
        reply_id = str(uuid.uuid4())
        reply = {'type': 'assistant', 'uuid': reply_id, 'parentUuid': user['uuid'], 'sessionId': session,
                 'session_id': session, 'cwd': str(root), 'timestamp': '2026-11-01T00:00:00Z',
                 'user_message_uuid': user['uuid'], 'message': {'role': 'assistant', 'id': reply_id,
                 'stop_reason': 'end_turn', 'content': [{'type': 'text', 'text': '401 Unauthorized' if failed else 'answer'}]}}
        if failed:
            reply['error'] = 'authentication_failed'
            reply['isApiErrorMessage'] = True
        append(reply)
        emit(reply)
        emit({'type': 'result', 'subtype': 'success', 'is_error': failed,
              'result': '401 Unauthorized' if failed else 'answer', 'session_id': session,
              'user_message_uuid': user['uuid']})
        emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle', 'session_id': session})
