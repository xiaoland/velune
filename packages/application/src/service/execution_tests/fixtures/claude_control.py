#!/usr/bin/env python3
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('2.1.286 (Claude Code)')
    sys.exit(0)
effort = None
for line in sys.stdin:
    record = json.loads(line)
    if record.get('type') == 'user':
        text = record['message']['content'][0]['text']
        with (root / 'steer-wire').open('a') as log:
            log.write(text + '\n')
        if record.get('uuid'):
            lifecycle = {'type': 'command_lifecycle', 'command_uuid': record['uuid'],
                         'session_id': record['session_id']}
            if text == 'same settings follow-up':
                print(json.dumps(dict(lifecycle, state='queued')), flush=True)
                (root / 'composed-queued').touch()
                deadline = time.monotonic() + 8
                while not (root / 'composed-release').exists():
                    if time.monotonic() >= deadline: sys.exit(2)
                    time.sleep(0.005)
            if text == 'hold submission receipt':
                (root / 'submission-hold-entered').touch()
                deadline = time.monotonic() + 8
                while not (root / 'submission-hold-release').exists():
                    if time.monotonic() >= deadline: sys.exit(2)
                    time.sleep(0.005)
            print(json.dumps(dict(lifecycle, state='started')), flush=True)
        if text in ('synthetic insert', 'synthetic queue insert'):
            (root / text.replace(' ', '-')).touch()
        if text in ('start background work', 'same settings follow-up', 'online settings follow-up',
                    'edited queued turn', 'follow-up after a runtime edit'):
            assert record['priority'] == 'later'
            with (root / 'background-effort').open('a') as log:
                log.write((sys.argv[sys.argv.index('--effort') + 1] if '--effort' in sys.argv else '') + '\n')
            with (root / 'background-owner').open('a') as log:
                log.write(str(os.getpid()) + '\n')
            if text == 'start background work':
                for task in ('one', 'two'):
                    print(json.dumps({'type': 'system', 'subtype': 'task_started',
                                      'task_id': task, 'task_type': 'local_workflow',
                                      'description': 'Synthetic background work'}), flush=True)
            print(json.dumps({'type': 'result', 'subtype': 'success', 'is_error': False,
                              'user_message_uuid': record['uuid'],
                              'session_id': record['session_id']}), flush=True)
            print(json.dumps(dict(lifecycle, state='completed')), flush=True)
            print(json.dumps({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'}),
                  flush=True)
    if record.get('type') != 'control_request':
        continue
    request = record['request']
    subtype = request['subtype']
    response = {'models': [], 'session_state': 'idle'}
    result_type = 'success'
    if subtype == 'initialize' and (root / 'catalog-efforts').exists():
        response['models'] = [{'value': 'default', 'displayName': 'Default', 'supportsEffort': True,
                               'supportedEffortLevels': ['low', 'medium', 'high']}]
    if subtype == 'interrupt':
        attempt = len(list(root.glob('entered-*'))) + 1
        with (root / 'wire').open('a') as log:
            log.write('interrupt\n')
        (root / ('entered-' + str(attempt))).touch()
        deadline = time.monotonic() + 8
        while not (root / ('release-' + str(attempt))).exists():
            if time.monotonic() >= deadline:
                sys.exit(2)
            time.sleep(0.005)
        if attempt == 1:
            result_type = 'error'
    elif subtype == 'mcp_status':
        response = {'mcpServers': []}
    elif subtype == 'mcp_set_servers':
        response = {'errors': {}}
    elif subtype == 'apply_flag_settings':
        effort = request['settings']['effortLevel']
        with (root / 'live-settings').open('a') as log:
            log.write('effort:' + str(effort) + '\n')
    elif subtype == 'get_settings':
        response = {'effective': {'effortLevel': effort}, 'applied': {'effort': effort}}
    elif subtype == 'set_model':
        response = {'model': request['model']}
        with (root / 'live-settings').open('a') as log:
            log.write('model:' + request['model'] + '\n')
        if (root / 'hold-setting').exists():
            (root / 'setting-entered').touch()
            deadline = time.monotonic() + 8
            while not (root / 'release-setting').exists():
                if time.monotonic() >= deadline: sys.exit(2)
                time.sleep(0.005)
        if (root / 'reject-setting').exists():
            result_type = 'error'
    elif subtype == 'stop_task':
        task = request['task_id']
        with (root / 'live-settings').open('a') as log:
            log.write('stop:' + task + '\n')
        print(json.dumps({'type': 'system', 'subtype': 'task_updated',
                          'task_id': task, 'patch': {'status': 'killed'}}), flush=True)
    elif subtype == 'set_permission_mode' and request['mode'] == 'acceptEdits' and (root / 'background-owner').exists():
        response = {'mode': request['mode']}
        with (root / 'live-settings').open('a') as log:
            log.write('permission:' + request['mode'] + '\n')
    elif subtype == 'set_permission_mode':
        with (root / 'steer-wire').open('a') as log:
            log.write(request['mode'] + '\n')
        (root / 'steer-entered').touch()
        deadline = time.monotonic() + 8
        while not (root / 'release-steer').exists():
            if time.monotonic() >= deadline:
                sys.exit(2)
            time.sleep(0.005)
    print(json.dumps({'type': 'control_response', 'response': {
        'subtype': result_type, 'request_id': record['request_id'], 'response': response
    }}), flush=True)
