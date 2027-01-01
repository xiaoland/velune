#!/usr/bin/env python3
import json, pathlib, sys, time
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
    if method == 'config/read':
        result = {'config': {'model_provider': 'openai', 'model': 'synthetic-native'}}
    elif method == 'thread/start':
        with (root / 'wire').open('a') as log: log.write('thread/start\n')
        (root / 'entered-1').touch()
        deadline = time.monotonic() + 8
        while not (root / 'release-1').exists():
            if time.monotonic() >= deadline: sys.exit(2)
            time.sleep(0.005)
        result = {'thread': {'id': 'created-thread', 'cwd': str(root)}, 'model': 'synthetic-native'}
    print(json.dumps({'id': record['id'], 'result': result}), flush=True)
