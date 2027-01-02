#!/usr/bin/env python3
import base64
import fcntl
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import threading
import time

import native

root = Path(__file__).parent
config = json.loads((root / 'peer.json').read_text())

fixture = config['fixture']
control = None
wire = root / 'wire'

if config.get('trackCloseChild') and '--validate' not in sys.argv:
    child = subprocess.Popen(['/bin/sleep', '90'], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    (root / f'close-child-{os.getpid()}').write_text(str(child.pid))

pi_writer = None


def claim_pi_writer():
    global pi_writer
    if config.get('flushPiHistory') and pi_writer is None:
        pi_writer = native.pi_path().with_suffix('.writer.lock').open('a')
        fcntl.flock(pi_writer, fcntl.LOCK_EX | fcntl.LOCK_NB)


if '--session' in sys.argv and '--validate' not in sys.argv:
    claim_pi_writer()


def record_codex(frame):
    if frame.get('method') == 'turn/completed':
        turn = frame['params']['turn']
        for row in native.lines(wire):
            if row['method'] == 'turn/start' and f"turn-{row['id']}" == turn['id']:
                item = {'id': f"user-{row['id']}", 'type': 'userMessage', 'content': row['params']['input']}
                native.append(root / 'completed', dict(turn, items=[item]))


def record_claude(frame):
    if frame.get('type') == 'command_lifecycle' and frame['state'] == 'started':
        for row in native.lines(wire):
            if row.get('uuid') == frame['command_uuid']:
                append_claude(row['session_id'], {
                    'type': 'user', 'uuid': row['uuid'], 'message': row['message']})
                break
    elif frame.get('type') == 'assistant' and fixture.get('persistAssistant'):
        append_claude(frame['session_id'], {
            'type': 'assistant', 'uuid': frame['uuid'], 'message': frame['message']})


def append_claude(session, entry):
    project = Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects' / 'synthetic'
    project.mkdir(parents=True, exist_ok=True)
    path = project / (session + '.jsonl')
    history = native.lines(path)
    native.append(path, dict(entry, parentUuid=history[-1]['uuid'] if history else None,
        sessionId=session, cwd=str(root), timestamp='2026-12-07T00:00:00Z'))


def record_snapshot(frame):
    if frame.get('event') == 'snapshot':
        (root / 'published').write_text(json.dumps(frame['snapshot']))


def record_pi_message(frame):
    path = native.pi_path()
    if frame.get('statusKey') == 'velune.rewind':
        # Keep the SessionManager header and the first user/assistant pair.
        path.write_text(''.join(path.read_text().splitlines(keepends=True)[:3]))
    elif frame.get('type') == 'message_end':
        native.pi_append(path, frame['message'])
    elif frame.get('type') == 'compaction_end' and frame.get('reason') == 'threshold':
        native.pi_append(path, {'id': 'auto-compaction', 'role': 'compactionSummary',
                                'summary': 'native summary'})
    else:
        return
    path.with_name(path.stem + '-history.json').write_text(json.dumps({
        'cwd': str(path.parent), 'messages': native.pi_messages(path)}))


on_frame = {'record_pi_message': record_pi_message, 'record_snapshot': record_snapshot,
            'record_codex': record_codex, 'record_claude': record_claude}.get(fixture.get('onFrame'))


def release():
    with control.makefile('r') as frames:
        for line in frames:
            frame = json.loads(line)
            if frame.get('marker'):
                control.sendall(line.encode())
                continue
            if on_frame:
                on_frame(frame)
            native.emit({**config['envelope'], **frame})
    os._exit(0)


def codex_history(request, result):
    method = request['method']
    if fixture.get('window'):
        return codex_window(request, result)
    if method not in ('thread/read', 'thread/resume'):
        return
    thread = result['thread'] = result['thread'].copy()
    requested = request['params']['threadId']
    if requested == fixture.get('other'):
        result['thread'] = dict(thread, id=requested,
                                turns=json.loads((root / 'history').read_text())[:1])
    elif requested != thread['id'] and not (root / 'history').exists():
        result['thread'] = dict(thread, id=requested, parentThreadId=thread['id'], turns=[])
    elif (root / 'history').exists():
        turns = json.loads((root / 'history').read_text())
        if request['params']['threadId'] == fixture['fork']:
            thread['id'] = fixture['fork']
            cutoff = (root / 'fork-cutoff').read_text()
            turns = turns[:1 + next(i for i, turn in enumerate(turns) if turn['id'] == cutoff)]
        thread['turns'] = turns
    elif method == 'thread/read':
        thread['turns'] = native.lines(root / 'completed')


def codex_window(request, result):
    method = request['method']
    if method not in ('thread/read', 'thread/resume', 'thread/turns/list', 'thread/items/list'):
        return
    params = request['params']
    if method in ('thread/read', 'thread/resume'):
        assert params.get('includeTurns') is not True
        result['thread'] = dict(fixture['bootstrap']['thread/read']['thread'], id=params['threadId'])
        return
    turns = json.loads((root / 'history').read_text()) + native.lines(root / 'completed')
    if method == 'thread/turns/list':
        assert params.get('sortDirection') == 'desc'
        cursor = int(params.get('cursor') or len(turns))
        start = max(0, cursor - params['limit'])
        result.update(data=[{k: turn[k] for k in ('id', 'status')}
                            for turn in reversed(turns[start:cursor])],
                      nextCursor=str(start) if start else None)
    else:
        result.update(data=[{'turnId': turn['id'], 'item': item}
                            for turn in turns if turn['id'] == params['turnId']
                            for item in turn['items']], nextCursor=None)


def codex_request(record):
    if record['method'] == 'thread/read' and fixture.get('window'):
        try:
            (root / 'hold-window').unlink()
        except FileNotFoundError:
            return
        return 'gate'


def acp_history(request, result):
    if request['method'] != 'session/load':
        return

    def chunk(role, content):
        native.emit({'jsonrpc':'2.0','method':'session/update','params':{
            'sessionId':request['params']['sessionId'],'update':{
                'sessionUpdate':role+'_message_chunk','content':content}}})

    if (root / 'history').exists():
        for text in json.loads((root / 'history').read_text()):
            for role, content in [('user', text), ('agent', 'reply')]:
                chunk(role, {'type':'text','text':content})
    elif (root / 'acp-replay').exists():
        for message in native.lines(root / 'acp-replay'):
            chunk(message['role'], message['content'])
    else:
        for record in native.lines(wire):
            if record['method'] == 'session/prompt':
                chunk('user', record['params']['prompt'][0])


def acp_request(record):
    if record['method'] == 'session/new' and (root / 'history').exists():
        return 'gate'
    if record['method'] == 'session/close' and (root / f"hold-close-{record['pid']}").exists():
        return 'gate'


def claude_request(record):
    if record['method'] == 'initialize':
        if '--session-id' in sys.argv:
            log_request(dict(record, method='--session-id'))
        if '--resume-session-at' in sys.argv:
            return 'gate'
        if fixture.get('workInFlight'):
            work = json.loads((root / 'work-in-flight').read_text())
            native.emit({'type': 'control_response', 'response': {
                'subtype': 'success', 'request_id': record['request_id'],
                'response': {'models': [], 'mcpServers': [], 'errors': {}, 'work_in_flight': work}}})
            for flag in ('--session-id', '--resume'):
                if flag in sys.argv:
                    session = sys.argv[sys.argv.index(flag) + 1]
                    native.emit({'type': 'system', 'subtype': 'background_tasks_changed',
                                 'session_id': session, 'tasks': []})
                    break
            return 'handled'


def cohub_request(record):
    if record['method'] == 'init' and record.get('nativeId') is None:
        native.emit({'type':'event', 'event':'snapshot', 'snapshot':{'messages':[], 'executions':{'records':[]}, 'turnRunning':False}})
        native.emit({'type':'response','id':record['id'],'ok':True,'data':{}})
        return 'handled'
    if record['method'] == 'shutdown' and (delay := config.get('closeDelayMs')):
        (root / 'close-entered').touch()
        time.sleep(delay / 1000)


def pi_request(record):
    if record['method'] != 'prompt':
        return
    if record['message'].startswith('/velune-projection-sync '):
        record['method'] = 'projection-sync'
        return 'pass'
    if record['message'].startswith('/velune-background-work '):
        record['method'] = 'background-work'
        data = json.loads(base64.urlsafe_b64decode(record['message'].split(' ', 1)[1] + '==='))
        if data['operation'] != 'snapshot':
            record['operation'] = data
            return 'gate'
        if config.get('gateBackgroundSnapshot'):
            return 'gate'
        if not (root / 'background').exists():
            return 'pass'
        native.emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1',
                     'statusText':(root / 'background').read_text()})
        native.emit({'type':'response','command':'prompt','id':record['id'],'success':True,'data':{'disposition':'handled'}})
        return 'handled'
    claim_pi_writer()


on_request = {'acp': acp_request, 'claude': claude_request, 'codex': codex_request, 'cohub': cohub_request,
              'pi': pi_request}.get(fixture.get('onRequest'))
history = {'acp': acp_history, 'codex': codex_history}.get(fixture.get('history'))


def log_request(record):
    with wire.open('a') as log:
        print(json.dumps(record), file=log)


def probe_gateway(kind):
    import urllib.request
    import urllib.error
    token = os.environ['VELUNE_GATEWAY_TOKEN']
    model = 'upstream-model'
    if kind == 'codex':
        endpoint = next(json.loads(arg.split('=', 1)[1]) for arg in sys.argv if arg.startswith('model_providers.velune.base_url='))
        url = endpoint + '/responses'
        body = {'model': model, 'input': 'synthetic'}
    elif kind == 'claude':
        url = os.environ['ANTHROPIC_BASE_URL'] + '/v1/messages'
        body = {'model': model, 'messages': [{'role': 'user', 'content': 'synthetic'}], 'max_tokens': 16}
    else:
        catalog = json.loads(Path(sys.argv[sys.argv.index('--models-path') + 1]).read_text())
        provider = catalog['providers']['velune-gateway']
        entry = next(m for m in provider['models'] if m['modelRecordKey'] == model)
        url = entry.get('baseUrl', provider['baseUrl']).removesuffix('/v1') + '/v1/messages'
        body = {'model': entry['id'], 'messages': [{'role': 'user', 'content': 'synthetic'}], 'max_tokens': 16}
    assert url.startswith('http://127.0.0.1:'), url
    request = urllib.request.Request(url, json.dumps(body).encode(), {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json', 'anthropic-version': '2023-06-01'})
    try:
        urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=8)
    except urllib.error.HTTPError as error:
        (root / 'gateway-probe-status').write_text(str(error.code))
        (root / 'gateway-probe-body').write_bytes(error.read())
        (root / 'gateway-probe-headers').write_text(json.dumps({key.lower(): value for key, value in error.headers.items()}))
        if config.get('gatewayProbeCascade'):
            # An ACP tool result whose active call has already disappeared.
            assert kind == 'claude'
            body['messages'].append({'role': 'user', 'content': [
                {'type': 'tool_result', 'tool_use_id': 'toolu_vacp_stale_fixture', 'content': 'synthetic'}]})
            follow_up = urllib.request.Request(url, json.dumps(body).encode(), request.headers)
            try:
                urllib.request.build_opener(urllib.request.ProxyHandler({})).open(follow_up, timeout=8)
            except urllib.error.HTTPError as rejected:
                (root / 'gateway-probe-conflict').write_text(str(rejected.code))
                assert 'tool results have no matching CLI interaction' in rejected.read().decode()
            else:
                raise AssertionError('stale tool result unexpectedly accepted')
        return
    raise AssertionError('synthetic upstream unexpectedly succeeded')


def ungated():
    global control
    for request in native.records():
        method = request.get('request', {}).get('subtype') or request.get('method') or request.get('type')
        record = dict(request, method=method, pid=os.getpid(), argv=sys.argv[1:])
        if config.get('gatewayProbe') == 'pi' and method == 'set_model':
            log_request(record)
            native.emit({'type':'response', 'id':request['id'], 'command':method, 'success':True,
                         'data':{'provider':request['provider'], 'id':request['modelId']}})
            continue
        route = on_request and on_request(record)
        if config.get('gatewayProbe') and method in ('turn/start', 'user', 'prompt') and 'synthetic upstream error' in json.dumps(request):
            probe_gateway(config['gatewayProbe'])
        log_request(record)
        if route == 'handled':
            continue
        key = request.get('response', {}).get('request_id', request.get('id'))
        if route == 'pass' or (route != 'gate' and method not in config['gate'] and key != 'contract-fence'):
            yield request
            continue
        if fixture.get('log'):
            with (root / 'requests').open('a') as log:
                print(json.dumps(request), file=log)
        if control is None:
            control = socket.create_connection(('127.0.0.1', config['port']))
            threading.Thread(target=release, daemon=True).start()
        control.sendall((json.dumps(dict(record, id=key)) + '\n').encode())
    if (delay := config.get('closeDelayMs')) and (pi_writer is not None or not config.get('flushPiHistory')):
        (root / 'close-entered').touch()
        time.sleep(delay / 1000)
        if config.get('flushPiHistory') and not (root / 'close-flushed').exists():
            native.pi_append(native.pi_path(), {'id':'final-history-entry',
                'role':'assistant','content':'flushed at close','stopReason':'stop'})
            with native.pi_path().open('r') as history:
                os.fsync(history.fileno())
            with native.pi_path().with_name(native.pi_path().stem + '-history.json').open('w') as history:
                json.dump({'cwd': str(root), 'messages': native.pi_messages(native.pi_path())}, history)
                history.flush()
                os.fsync(history.fileno())
        with (root / 'close-flushed').open('w') as history:
            history.write('confirmed history\n')
            history.flush()
            os.fsync(history.fileno())


def restart_observation(text, identity):
    with socket.create_connection(('127.0.0.1', config['port'])) as observation:
        record = {'text': text, 'identity': identity,
                  'ledgerPresent': (root / 'app/restart-resume-turns.json').exists()}
        observation.sendall((json.dumps(record) + '\n').encode())
        if text == fixture['resumeText']:
            with observation.makefile() as command:
                return json.loads(command.readline())['outcome']


if 'handler' in fixture:
    handler = getattr(native, fixture['handler'])
    if 'resumeText' in fixture:
        handler(ungated(), restart_observation)
    else:
        handler(ungated())
else:
    for request in ungated():
        if 'method' in request and 'id' in request:
            method = request['method']
            result = fixture['bootstrap'].get(method, {}).copy()
            if history:
                history(request, result)
            native.emit({**config['envelope'], 'id': request['id'], 'result': result})
