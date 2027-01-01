#!/usr/bin/env python3
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)
for line in sys.stdin:
    record = json.loads(line)
    if 'id' not in record:
        continue
    method = record['method']
    result = {}
    if method == 'project/list':
        (root / 'project-list-entered').touch()
        result = {'data': [], 'nextCursor': None}
    elif method == 'thread/list':
        params = record['params']
        indexed = params.get('useStateDbOnly', False)
        with (root / 'list-wire').open('a') as log:
            log.write('indexed\n' if indexed else 'repair\n')
        database = root / 'list-db'
        if not indexed:
            (root / 'entered-1').touch()
            deadline = time.monotonic() + 8
            while not (root / 'release-1').exists():
                if time.monotonic() >= deadline: sys.exit(2)
                time.sleep(0.005)
            rows = [{'id': '00000000-0000-7000-8000-000000000010', 'cwd': str(root), 'preview': 'Original thread',
                     'createdAt': 100, 'updatedAt': 100, 'historyMode': 'paginated'}]
            if any((pathlib.Path(os.environ['CODEX_HOME']) / 'sessions').rglob('rollout-*.jsonl')):
                rows.append({'id': 'imported-thread', 'cwd': str(root), 'preview': 'Imported thread',
                             'createdAt': 90, 'updatedAt': 90, 'historyMode': 'paginated'})
            database.write_text(json.dumps(rows))
        rows = json.loads(database.read_text()) if database.exists() else []
        result = {'data': rows, 'nextCursor': None}
    elif method == 'thread/read':
        result = {'thread': {'id': record['params']['threadId'], 'cwd': str(root),
                             'preview': 'Original thread', 'historyMode': 'paginated'}}
    elif method == 'thread/items/list':
        item = {'id': 'message', 'type': 'agentMessage', 'text': 'Readable while indexing'}
        result = {'data': [{'turnId': 'turn', 'item': item}], 'nextCursor': None}
    elif method == 'thread/turns/list':
        result = {'data': [{'id': 'turn', 'status': 'completed'}], 'nextCursor': None}
    print(json.dumps({'id': record['id'], 'result': result}), flush=True)
