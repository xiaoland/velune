#!/usr/bin/python3
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('0.2.0-rc.2')
    sys.exit(0)
sid = 'session'
deepseek = '--profile' in sys.argv
model = '["provider","model"]' if deepseek else 'model'
next_model = '[ "provider", "next-model" ]' if deepseek else 'next-model'
catalog = [{"id":"model","name":"Model","type":"select","category":"model","currentValue":model,
    "options":[{"group":"models","name":"Models","options":[{"value":model,"name":"Model"}, {"value":next_model,"name":"Next"}]}]}]
if (root/"effort-options").exists():
    catalog.append({"id":"thought_level","name":"Effort","type":"select","category":"thought_level","currentValue":"low","options":[{"value":"low","name":"Low"}]})
# Observe file discovery at process start, before ACP initialization.
rule = pathlib.Path.home() / ".devin/rules/conditional.md"
has_rule = rule.is_file() and "synthetic rule" in rule.read_text()
def emit(**value):
    print(json.dumps(dict(jsonrpc="2.0", **value)), flush=True)
for line in sys.stdin:
    request = json.loads(line)
    method = request.get('method')
    native_id = request.get('params', {}).get('sessionId')
    with (root/'wire').open('a') as log:
        log.write(json.dumps(dict(pid=os.getpid(), hasRule=has_rule, method=method, sessionId=native_id, model=catalog[0]["currentValue"],
            servers=[entry['name'] for entry in request.get('params',{}).get('mcpServers',[])],
            value=request.get('params', {}).get('value'))) + '\n')
    if method == 'session/cancel':
        (root/'cancel-seen').touch()
        continue
    request_id = request['id']
    if method == 'initialize':
        emit(id=request_id,result={"protocolVersion":1,"agentCapabilities":{
            "loadSession":(root/'can-load').exists(),"sessionCapabilities":{} if (root/'no-resume').exists() else {"resume":{}},
            "mcpCapabilities":{"http":True}}})
    elif method in ('session/new', 'session/resume'):
        emit(id=request_id,result={"sessionId":sid,"configOptions":catalog})
    elif method == 'session/load':
        assert native_id == sid and (root/'can-load').exists()
        emit(id=request_id,result={"configOptions":catalog})
    elif method == 'session/set_config_option':
        if (root/'block-config').exists():
            (root/'config-entered').touch()
            deadline = time.monotonic() + 8
            while not (root/'release-config').exists() and time.monotonic() < deadline:
                time.sleep(.005)
            assert (root/'release-config').exists(), 'owner did not progress'
        if (root/'reject-model').exists():
            emit(id=request_id,error={"code":-32602,"message":"synthetic model rejected"})
            continue
        if not (root/'unconfirmed-model').exists():
            catalog[0]["currentValue"] = request["params"]["value"]
        emit(id=request_id,result={"configOptions":catalog})
    elif method == 'session/prompt':
        assert native_id == sid
        text = request["params"]["prompt"][0]["text"]
        emit(method='session/update',params={"sessionId":sid,"update":{"sessionUpdate":
            "agent_message_chunk","content":{"type":"text","text":"synthetic partial output"}}})
        if text == 'omit session selector':
            emit(method='session/update',params={"sessionId":sid,"update":{
                "sessionUpdate":"config_option_update","configOptions":[]}})
        if text == 'disconnect':
            deadline = time.monotonic() + 8
            while not (root/'disconnect-now').exists() and time.monotonic() < deadline:
                time.sleep(.005)
            sys.exit(0)
        if text == 'hold until released':
            (root/'prompt-entered').touch()
            deadline = time.monotonic() + 8
            while not (root/'release-prompt').exists() and time.monotonic() < deadline:
                time.sleep(.005)
            assert (root/'release-prompt').exists(), 'owner did not progress'
        if text != 'hold':
            emit(id=request_id,result={"stopReason":"end_turn"})
    else:
        raise RuntimeError(method)
