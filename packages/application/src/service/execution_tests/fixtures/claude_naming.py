#!/usr/bin/env python3
import datetime, json, os, pathlib, re, sys, uuid

if '--version' in sys.argv:
    print('2.1.286 (Claude Code)')
    sys.exit(0)

for line in sys.stdin:
    record = json.loads(line)
    if record['type'] == 'control_request':
        response = {'models': [], 'mcpServers': [], 'errors': {}}
        print(json.dumps({'type': 'control_response', 'response': {
            'subtype': 'success', 'request_id': record['request_id'], 'response': response
        }}), flush=True)
    elif record['type'] == 'user':
        session = sys.argv[sys.argv.index('--session-id') + 1]
        cwd = str(pathlib.Path.cwd())
        project = pathlib.Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects' / re.sub(r'[^a-zA-Z0-9]', '-', cwd)
        project.mkdir(parents=True, exist_ok=True)
        now = datetime.datetime.now(datetime.timezone.utc).isoformat()
        user = {'type': 'user', 'uuid': record['uuid'], 'parentUuid': None,
                'sessionId': session, 'cwd': cwd, 'timestamp': now, 'message': record['message']}
        assistant = {'type': 'assistant', 'uuid': str(uuid.uuid4()), 'parentUuid': user['uuid'],
                     'sessionId': session, 'session_id': session, 'cwd': cwd, 'timestamp': now,
                     'message': {'role': 'assistant', 'id': 'reply', 'stop_reason': 'end_turn',
                                 'content': [{'type': 'text', 'text': 'synthetic assistant reply'}]}}
        path = project / (session + '.jsonl')
        with path.open('w') as history:
            for row in [user, assistant]:
                history.write(json.dumps(row) + '\n')
        # Ordinary stream-json sends are accepted by this lifecycle event;
        # assistant/result records alone deliberately cannot acknowledge them.
        print(json.dumps({'type': 'command_lifecycle', 'state': 'started',
                          'command_uuid': record['uuid'], 'session_id': session}), flush=True)
        print(json.dumps(assistant), flush=True)
        print(json.dumps({'type': 'result', 'subtype': 'success', 'is_error': False,
                          'session_id': session}), flush=True)
        # Claude's title can be persisted separately from the stdout transcript.
        if record['message']['content'][0]['text'] == 'native titled prompt':
            with path.open('a') as history:
                history.write(json.dumps({'type': 'ai-title', 'sessionId': session,
                                          'aiTitle': 'Native Claude title'}) + '\n')
        print(json.dumps({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'}),
              flush=True)
