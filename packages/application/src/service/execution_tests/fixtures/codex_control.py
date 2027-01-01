#!/usr/bin/env python3
import json, os, pathlib, select, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0'); sys.exit(0)
def break_stdout():
    # A non-JSON line is only logged now; ending stdout is what fails the connection.
    sys.stdout.flush(); os.close(1); sys.stdout = open(os.devnull, 'w')
def emit(method, params):
    print(json.dumps({'method':method, 'params':params}), flush=True)
def ack(request, result):
    print(json.dumps({'id':request['id'], 'result':result}), flush=True)
def approval(turn='turn'):
    print(json.dumps({'id':'approval', 'method':'item/commandExecution/requestApproval',
        'params':{'threadId':'thread','turnId':turn,'command':'true','availableDecisions':['accept','decline']}}), flush=True)
thread_id = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee' if (root / 'mode').read_text() in ('sync-send-missing', 'project-membership') else 'thread'
held = None
held_send = None
held_steer = None
held_echo = None
flooded = False
current_turn = 'turn'
held_children = []
managed_background_active = False
snapshot_parent_active = False
snapshot_child_active = False
attempt = 0
turn_count = 0
buffer = ''
while True:
    if snapshot_parent_active and (root / 'finish-parent').exists():
        snapshot_parent_active = False
        emit('thread/status/changed', {'threadId':thread_id,'status':{'type':'idle'}})
    if snapshot_child_active and (root / 'finish-child').exists():
        snapshot_child_active = False
        emit('turn/completed', {'threadId':'child-a','turn':{'id':'child-turn','status':'completed'}})
    if managed_background_active and (root / 'finish-managed-background').exists():
        managed_background_active = False
        for child in ('child-a', 'child-b'):
            emit('turn/completed', {'threadId':child,'turn':{'id':'turn-' + child,'status':'completed'}})
            emit('thread/status/changed', {'threadId':child,'status':{'type':'idle'}})
        # Fill the pipe after the terminal events, forcing the Rust reader to
        # queue them before the read-only helper can unblock the Core owner.
        emit('synthetic/pipeBarrier', {'threadId':'thread','padding':'x' * (2 * 1024 * 1024)})
        (root / 'managed-background-finished').touch()
    if held_echo and (root / 'finish-without-echo').exists():
        emit('turn/completed', {'threadId':'thread','turn':{'id':current_turn,'status':'completed'}})
        held_echo = None
        (root / 'no-echo-terminal').touch()
    if held_echo and (root / 'release-echo').exists():
        emit('item/completed', {'threadId':'thread','turnId':current_turn,'item':{'id':'user-' + str(turn_count),'type':'userMessage','content':held_echo['params']['input']}})
        held_echo = None
        (root / 'echo-written').touch()
    if not flooded and (root / 'saturate-writer').exists():
        flooded = True
        for i in range(4):
            print(json.dumps({'id':str(i) + ('x' * (64 * 1024)), 'method':'synthetic/unsupported','params':{'threadId':'thread'}}), flush=True)
        emit('item/started', {'threadId':'thread','item':{'id':'writer-ready','type':'agentMessage','text':'synthetic writer receipts primed'}})
        (root / 'writer-blocked').touch()
        while root.exists() and not (root / 'fail-connection').exists():
            if (root / 'check-alive').exists(): (root / 'alive-before-cleanup').touch()
            time.sleep(0.005)
        break_stdout()
        (root / 'failure-written').touch()
        while root.exists() and not (root / 'release-stdin').exists(): time.sleep(0.005)
    if held_send and (root / 'release-send').exists():
        ack(held_send, {'turn':{'id':current_turn}}); held_send = None
    if held_steer and (root / 'release-steer').exists():
        ack(held_steer, {}); held_steer = None
    if (root / 'check-alive').exists():
        (root / 'alive-before-cleanup').touch()
    if held_children and (root / 'release-children').exists():
        for child in held_children:
            print(json.dumps({'id':child['id'], 'error':{'code':-32600,'message':'child rejected'}}), flush=True)
        held_children.clear()
    if held and (root / ('release-' + str(attempt))).exists():
        mode = (root / 'mode').read_text()
        if mode == 'reject':
            print(json.dumps({'id':held['id'], 'error':{'code':-32600,'message':'parent rejected'}}), flush=True)
        else:
            ack(held, {})
        held = None
    if '\n' not in buffer:
        ready, _, _ = select.select([sys.stdin], [], [], 0.005)
        if not ready: continue
        chunk = os.read(0, 65536)
        if not chunk: break
        buffer += chunk.decode()
        if '\n' not in buffer: continue
    line, buffer = buffer.split('\n', 1)
    request = json.loads(line)
    with (root / 'wire').open('a') as log: log.write(json.dumps(request) + '\n')
    method = request.get('method')
    if method == 'initialize': ack(request, {})
    elif method == 'config/read': ack(request, {'config':{'model_provider':'changed-default' if (root / 'changed-default').exists() else 'openai','model':'synthetic-native'}})
    elif method == 'thread/start':
        if (root / 'mode').read_text() == 'library':
            home = pathlib.Path(os.environ['CODEX_HOME'])
            expected = ['hooks.json', 'agents/reviewer.toml', 'rules/example.rules',
                        'skills/ui-check/SKILL.md', 'prompts/release-notes.md']
            (root / 'library-files').write_text(json.dumps([path for path in expected if (home / path).is_file()]))
            (root / 'launch-args').write_text(json.dumps(sys.argv[1:]))
        with (root / 'thread-processes').open('a') as log: log.write(str(os.getpid()) + '\n')
        ack(request, {'thread':{'id':thread_id,'name':'Synthetic','cwd':str(root)},'model':'synthetic-native'})
    elif method == 'project/list' and (root / 'mode').read_text() == 'project-membership':
        ack(request, {'data': [], 'nextCursor': None})
    elif method == 'thread/list' and (root / 'mode').read_text() == 'project-membership':
        rows = [] if request['params'].get('archived') or not (root / 'project-history').exists() else [{
            'id': thread_id, 'name': 'Created in a new project', 'cwd': str(root),
            'createdAt': 1789826400, 'updatedAt': 1789826400,
        }]
        ack(request, {'data': rows, 'nextCursor': None})
    elif method == 'thread/fork' and (root / 'compound-history').exists():
        ack(request, {'thread':{'id':'abcdabcd-1abc-4abc-8abc-abcdabcdabcd'}})
    elif method in ['thread/read', 'thread/resume'] and (root / 'compound-history').exists():
        thread = request['params']['threadId']
        turns = json.loads((root / 'compound-history').read_text())
        ack(request, {'model':'synthetic-native','thread':{'id':thread,'cwd':str(root),
            'path':str(root / 'compound-rollout.jsonl'),'model':'synthetic-native','modelProvider':'openai','historyMode':'legacy',
            'turns':turns[:1] if thread == 'abcdabcd-1abc-4abc-8abc-abcdabcdabcd' else turns}})
    elif method == 'model/list' and (root / 'compound-history').exists():
        ack(request, {'data':[{'model':'synthetic-native','displayName':'Synthetic'}],'nextCursor':None})
    elif method == 'thread/resume':
        provider = 'velune' if (root / 'mode').read_text() == 'managed-queue-background' else 'openai'
        resume = {'id':thread_id,'modelProvider':provider}
        if (root / 'project-history').exists(): resume['cwd'] = str(root)
        ack(request, {'thread':resume})
    elif method == 'thread/backgroundTerminals/list': ack(request, {'data':[]})
    elif method == 'thread/read':
        if (root / 'reject-provider-check').exists():
            print(json.dumps({'id':request['id'], 'error':{'code':-32600,'message':'provider-check-required'}}), flush=True)
            continue
        thread = request['params']['threadId']
        provider = 'openai'
        if (root / 'mode').read_text() == 'queue-after-child-completed':
            assert thread == thread_id, thread
            running = snapshot_parent_active
            fail_read = root / 'fail-turn-read'
            if not running and request['params'].get('includeTurns') and fail_read.exists():
                fail_read.unlink()
                print(json.dumps({'id':request['id'], 'error':{'code':-32000,'message':'synthetic turn read failure'}}), flush=True)
                continue
            status = {'type':'active', 'activeFlags':[]} if running else {'type':'idle'}
            turns = [{'id':'parent-turn','status':'completed','items':[{'id':'user-parent-turn',
                'type':'userMessage','content':[{'type':'text','text':'leave a child running'}]}]}] if not running and thread == thread_id else []
            ack(request, {'thread':{'id':thread,'modelProvider':provider,'historyMode':'legacy','status':status,'turns':turns}})
            continue
        if (root / 'mode').read_text() == 'managed-queue-background':
            provider = 'velune'
            armed = root / 'finish-background-during-provider-read'
            if thread == 'thread' and request['params'].get('includeTurns') is False and armed.exists():
                armed.unlink()
                (root / 'finish-managed-background').touch()
                deadline = time.monotonic() + 5
                while not (root / 'managed-background-finished').exists():
                    if time.monotonic() >= deadline: sys.exit(2)
                    time.sleep(0.005)
        read = {'id':thread,'modelProvider':provider,'historyMode':'legacy','turns':[],
                'parentThreadId':'thread' if thread.startswith('child-') else None}
        if (root / 'project-history').exists(): read['cwd'] = str(root)
        ack(request, {'thread':read})
    elif method == 'turn/start':
        with (root / 'turn-processes').open('a') as log: log.write(str(os.getpid()) + '\n')
        turn_count += 1
        mode = (root / 'mode').read_text()
        if mode == 'compound-hold':
            current_turn = 'replacement'
            held_send = request
            (root / 'send-entered').touch()
            continue
        if mode == 'queue-after-child-completed':
            first = request['params']['input'][0]['text'] == 'leave a child running'
            current_turn = 'parent-turn' if first else 'next-turn'
            if not first and (root / 'reject-model').exists():
                print(json.dumps({'id':request['id'], 'error':{'code':-32602,'message':'synthetic model rejected'}}), flush=True)
                continue
            ack(request, {'turn':{'id':current_turn}})
            emit('turn/started', {'threadId':thread_id,'turn':{'id':current_turn}})
            emit('item/completed', {'threadId':thread_id,'turnId':current_turn,'item':{'id':'user-' + current_turn,'type':'userMessage','content':request['params']['input']}})
            if first:
                snapshot_parent_active = True
                snapshot_child_active = True
                emit('thread/started', {'thread':{'id':'child-a','parentThreadId':thread_id}})
                emit('thread/status/changed', {'threadId':'child-a','status':{'type':'active','activeFlags':[]}})
                emit('turn/started', {'threadId':'child-a','turn':{'id':'child-turn'}})
            else:
                emit('turn/completed', {'threadId':thread_id,'turn':{'id':current_turn,'status':'completed'}})
            continue
        if mode == 'managed-queue-background':
            text = request['params']['input'][0]['text']
            current_turn = 'managed-first' if text == 'start managed background' else 'managed-next'
            ack(request, {'turn':{'id':current_turn}})
            emit('turn/started', {'threadId':'thread','turn':{'id':current_turn}})
            emit('item/completed', {'threadId':'thread','turnId':current_turn,'item':{'id':'user-' + current_turn,'type':'userMessage','content':request['params']['input']}})
            if current_turn == 'managed-first':
                managed_background_active = True
                for child in ('child-a', 'child-b'):
                    emit('thread/started', {'thread':{'id':child,'parentThreadId':thread_id}})
                    emit('thread/status/changed', {'threadId':child,'status':{'type':'active','activeFlags':[]}})
                    emit('turn/started', {'threadId':child,'turn':{'id':'turn-' + child}})
            emit('turn/completed', {'threadId':'thread','turn':{'id':current_turn,'status':'completed'}})
            continue
        if mode == 'draft-first-reject':
            print(json.dumps({'id':request['id'], 'error':{'code':-32600,'message':'first input explicitly rejected'}}), flush=True)
            (root / 'send-entered').touch()
            continue
        if mode == 'draft-first-disconnect':
            (root / 'send-entered').touch()
            sys.exit(0)
        if mode == 'draft-first-hold':
            current_turn = 'draft-turn'
            held_send = request
            (root / 'send-entered').touch()
            (root / ('send-entered-' + str(os.getpid()))).touch()
            emit('turn/started', {'threadId':'thread','turn':{'id':current_turn}})
            emit('item/completed', {'threadId':'thread','turnId':current_turn,'item':{'id':'draft-user','type':'userMessage','content':request['params']['input']}})
            emit('item/started', {'threadId':'thread','turnId':current_turn,'item':{'id':'assistant','type':'agentMessage','text':'draft output before send ACK'}})
            approval(current_turn)
            continue
        if mode.startswith('send-'):
            current_turn = 'turn-' + str(turn_count)
            if turn_count > 1 and mode == 'send-reject':
                print(json.dumps({'id':request['id'], 'error':{'code':-32600,'message':'input explicitly rejected'}}), flush=True)
                (root / 'send-entered').touch()
                continue
            if turn_count > 1 and mode == 'send-disconnect':
                (root / 'send-entered').touch()
                sys.exit(0)
            if turn_count > 2 and mode == 'send-late-echo':
                ack(request, {'turn':{'id':current_turn}})
                held_echo = request
                (root / 'send-acked').touch()
                continue
            if turn_count == 1: ack(request, {'turn':{'id':current_turn}})
            else:
                held_send = request
                (root / 'send-entered').touch()
            if mode != 'send-no-id' or turn_count == 1:
                emit('turn/started', {'threadId':'thread','turn':{'id':current_turn}})
            if request['params']['input']:
                emit('item/completed', {'threadId':'thread','turnId':current_turn,'item':{'id':'user-' + str(turn_count),'type':'userMessage','content':request['params']['input']}})
            emit('item/started', {'threadId':'thread','turnId':current_turn,'item':{'id':'assistant-' + str(turn_count),'type':'agentMessage','text':'output before send ACK'}})
            if turn_count > 1 and mode != 'send-late-echo': approval(current_turn)
            if (turn_count == 1 and mode != 'send-writer-full') or mode == 'send-terminal' or (mode == 'send-late-echo' and turn_count == 2):
                emit('turn/completed', {'threadId':'thread','turn':{'id':current_turn,'status':'interrupted' if turn_count == 1 else 'completed'}})
            continue
        if mode == 'project-membership':
            ack(request, {'turn': {'id': 'project-turn'}})
            emit('turn/started', {'threadId': thread_id, 'turn': {'id': 'project-turn'}})
            emit('item/completed', {'threadId': thread_id, 'turnId': 'project-turn', 'item': {'id': 'project-user', 'type': 'userMessage', 'content': request['params']['input']}})
            emit('turn/completed', {'threadId': thread_id, 'turn': {'id': 'project-turn', 'status': 'completed'}})
            continue
        if mode == 'sync-send-missing':
            text = request['params']['input'][0]['text']
            if 'missing compatibility receipt' in text:
                ack(request, {'turn':{}})
            else:
                ack(request, {'turn':{'id':'compat-turn'}})
                emit('turn/started', {'threadId':thread_id,'turn':{'id':'compat-turn'}})
                emit('turn/completed', {'threadId':thread_id,'turn':{'id':'compat-turn','status':'completed'}})
            continue
        if mode == 'sync-send-failure' and turn_count == 2:
            ack(request, {'turn':{}})
            (root / 'sync-send-unconfirmed').touch()
            continue
        current_turn = 'gateway-' + str(turn_count) if mode == 'gateway-stop' else 'turn'
        ack(request, {'turn':{'id':current_turn}})
        emit('turn/started', {'threadId':'thread','turn':{'id':current_turn}})
        if mode == 'gateway-stop':
            emit('item/completed', {'threadId':'thread','turnId':current_turn,'item':{'id':'gateway-user-' + str(turn_count),'type':'userMessage','content':request['params']['input']}})
        emit('item/started', {'threadId':'thread','turnId':current_turn,'item':{'id':'assistant','type':'agentMessage','text':'initial output'}})
        if mode == 'sync-send-failure':
            emit('thread/started', {'thread':{'id':'child-a','parentThreadId':thread_id}})
            emit('thread/status/changed', {'threadId':'child-a','status':{'type':'active','activeFlags':[]}})
            emit('turn/started', {'threadId':'child-a','turn':{'id':'turn-child-a'}})
            emit('turn/completed', {'threadId':'thread','turn':{'id':'turn','status':'completed'}})
        elif mode != 'gateway-stop':
            for child in ('child-a', 'child-b'):
                emit('thread/started', {'thread':{'id':child,'parentThreadId':thread_id}})
                emit('thread/status/changed', {'threadId':child,'status':{'type':'active','activeFlags':[]}})
                emit('turn/started', {'threadId':child,'turn':{'id':'turn-' + child}})
            if mode == 'queue-background':
                emit('turn/completed', {'threadId':'thread','turn':{'id':'turn','status':'completed'}})
    elif method == 'turn/interrupt':
        if request['params']['threadId'] == 'thread':
            attempt += 1
            held = request
            (root / ('entered-' + str(attempt))).touch()
            emit('item/agentMessage/delta', {'threadId':'thread','turnId':current_turn,'itemId':'assistant','delta':' while interrupt pending'})
            mode = (root / 'mode').read_text()
            if mode != 'gateway-stop': approval(current_turn)
            if mode in ('terminal', 'gateway-stop'):
                emit('turn/completed', {'threadId':'thread','turn':{'id':current_turn,'status':'completed'}})
            if mode == 'failure':
                break_stdout()
                (root / 'malformed-written').touch()
        elif (root / 'mode').read_text() == 'children-held-reject':
            held_children.append(request)
            if len(held_children) == 2: (root / 'children-entered').touch()
        elif (root / 'mode').read_text() == 'sync-send-failure':
            assert request['params']['threadId'] == 'child-a'
            ack(request, {})
            emit('turn/completed', {'threadId':'child-a','turn':{'id':'turn-child-a','status':'interrupted'}})
        elif request['params']['threadId'] == 'child-b' and (root / 'mode').read_text() != 'terminal':
            print(json.dumps({'id':request['id'], 'error':{'code':-32600,'message':'child rejected'}}), flush=True)
        else: ack(request, {})
    elif method == 'turn/steer':
        if (root / 'mode').read_text() == 'steer-hold':
            held_steer = request
            (root / 'steer-entered').touch()
            emit('item/agentMessage/delta', {'threadId':'thread','turnId':current_turn,'itemId':'assistant','delta':' output before steer ACK'})
            approval(current_turn)
        else: ack(request, {})
    elif method is None and request.get('id') == 'approval':
        (root / 'reply-written').touch()
    elif 'id' in request: ack(request, {})
