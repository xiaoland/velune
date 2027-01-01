#!/usr/bin/python3
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('0.2.0-rc.2')
    sys.exit(0)
catalog = [{"id":"model","name":"Model","type":"select","category":"model",
        "currentValue":"[\"provider\",\"model\"]","options":[{"group":"models","name":"Models",
        "options":[{"value":"[\"provider\",\"model\"]","name":"Model"}]}]}]
def emit(**value):
    print(json.dumps(dict(jsonrpc="2.0", **value)), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    method = req.get('method')
    if 'id' not in req: continue
    id = req['id']
    if method == 'initialize':
        emit(id=id,result={"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}},"mcpCapabilities":{"http":True}}})
    elif method in ('session/new','session/resume'):
        emit(id=id,result={"sessionId":"session","configOptions":catalog if '--profile' in sys.argv else []})
    elif method == 'session/set_config_option':
        emit(id=id,result={"configOptions":catalog})
    elif method == 'session/prompt':
        if (root/'entered-prompt').exists():
            if (root/'stop-reason').exists():
                (root/'entered-next-prompt').touch()
                emit(id=id,result={"stopReason":"end_turn"})
                continue
            raise RuntimeError('unexpected replay')
        emit(id=id+999,error={"code":-32602,"message":"unrelated"})
        emit(method='session/update',params={"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"unrelated"}}})
        (root/'entered-prompt').touch()
        while not (root/'release-prompt').exists(): time.sleep(.005)
        if (root/'accept-before-error').exists():
            emit(method='session/update',params={"sessionId":"session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"accepted"}}})
            while not (root/'release-error').exists(): time.sleep(.005)
        if (root/'stop-reason').exists():
            emit(id=id,result={"stopReason":(root/'stop-reason').read_text()})
        else:
            emit(id=id,error={"code":-32602,"message":"synthetic delayed error"})
    else:
        emit(id=id,result={})
