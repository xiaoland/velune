#!/usr/bin/env python3
import datetime, json, os, pathlib, re, sys, uuid

if '--version' in sys.argv:
    print('2.1.286 (Claude Code)')
    sys.exit(0)

session = next((sys.argv[i+1] for i, a in enumerate(sys.argv[:-1])
                if a in ('--resume', '--session-id')), '')
cwd = str(pathlib.Path.cwd())
project = pathlib.Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects' / re.sub(r'[^a-zA-Z0-9]', '-', cwd)
project.mkdir(parents=True, exist_ok=True)
path = project / (session + '.jsonl')

def emit(row):
    print(json.dumps(row), flush=True)

for line in sys.stdin:
    frame = json.loads(line)
    if frame['type'] == 'control_request':
        emit({'type': 'control_response', 'response': {'subtype': 'success',
              'request_id': frame['request_id'], 'response': {'models': [], 'mcpServers': [], 'session_state': 'idle'}}})
    elif frame['type'] == 'user':
        rows = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        parent = next((row['uuid'] for row in reversed(rows) if 'uuid' in row), None)
        now = datetime.datetime.now(datetime.timezone.utc).isoformat()
        common = {'sessionId': session, 'session_id': session, 'cwd': cwd, 'timestamp': now}
        user = dict(common, type='user', uuid=frame['uuid'], parentUuid=parent, message=frame['message'])
        assistant = dict(common, type='assistant', uuid=str(uuid.uuid4()), parentUuid=user['uuid'],
                         message={'id': str(uuid.uuid4()), 'role': 'assistant', 'model': 'claude-sonnet-4-5',
                                  'stop_reason': 'end_turn', 'content': [{'type': 'text', 'text': 'synthetic reply'}]})
        with path.open('a') as history:
            for row in (user, assistant):
                history.write(json.dumps(row) + '\n')
        emit({'type': 'system', 'subtype': 'init', 'session_id': session, 'permissionMode': 'default'})
        emit({'type': 'command_lifecycle', 'state': 'started', 'command_uuid': frame['uuid'], 'session_id': session})
        emit(dict(frame, isReplay=True, session_id=session))
        emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'running'})
        emit(assistant)
        emit({'type': 'command_lifecycle', 'state': 'completed', 'command_uuid': frame['uuid'], 'session_id': session})
        emit({'type': 'result', 'subtype': 'success', 'is_error': False, 'session_id': session})
        emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'})
