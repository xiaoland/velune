use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path};
use velune_application::{ApplicationService, RuntimeExecution, RuntimeHome};
use velune_application_api::{
    ClientViewId, Command, config::RuntimeInstance, conversation::RuntimeKind,
};

const CODEX: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time
root = pathlib.Path(__file__).resolve().parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)

def emit(record):
    print(json.dumps(record), flush=True)

def thread(id):
    return {'id': id, 'cwd': str(root), 'name': 'MCP synthetic thread',
            'modelProvider': 'openai', 'historyMode': 'legacy'}

history = root / 'history.json'
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    method, params = request['method'], request.get('params', {})
    turns = json.loads(history.read_text()) if history.is_file() else []
    result = {}
    if method == 'config/read':
        result = {'config': {'model_provider': 'openai', 'model': 'fixture-model'}}
    elif method == 'model/list':
        if (root / 'block-models').exists():
            deadline = time.monotonic() + 10
            while not (root / 'release-models').exists() and time.monotonic() < deadline:
                time.sleep(.01)
            assert (root / 'release-models').exists(), 'model fixture was not released'
        result = {'data': [{'model': 'fixture-model', 'supportedReasoningEfforts': [
            {'reasoningEffort': 'high'}]}], 'nextCursor': None}
    elif method == 'thread/start':
        result = {'thread': thread('created'), 'model': 'fixture-model'}
    elif method in ('thread/resume', 'thread/read'):
        result = {'thread': thread(params['threadId'])}
        if params.get('includeTurns'):
            result['thread']['turns'] = turns
    elif method == 'thread/list':
        result = {'data': [thread('created')] if turns else [], 'nextCursor': None}
    elif method == 'project/list':
        result = {'data': [], 'nextCursor': None}
    elif method == 'thread/fork':
        result = {'thread': thread('forked')}
    elif method == 'thread/revert':
        turns = turns[:next(i for i, turn in enumerate(turns) if turn['id'] == params['beforeTurnId'])]
        history.write_text(json.dumps(turns))
    elif method == 'turn/start':
        with (root / 'turns.jsonl').open('a') as wire:
            wire.write(json.dumps(params) + '\n')
        id = 'turn-' + str(len((root / 'turns.jsonl').read_text().splitlines()))
        item = {'id': id + '-user', 'type': 'userMessage', 'content': params['input']}
        context = {'threadId': params['threadId'], 'turnId': id}
        result = {'turn': {'id': id}}
        emit({'method': 'turn/started', 'params': {**context, 'turn': {'id': id}}})
        emit({'method': 'item/completed', 'params': {**context, 'item': item}})
        turns.append({'id': id, 'status': 'completed', 'items': [item]})
        history.write_text(json.dumps(turns))
        emit({'method': 'turn/completed', 'params': {**context, 'turn': {'id': id, 'status': 'completed'}}})
    emit({'id': request['id'], 'result': result})
"#;

pub(super) fn install(
    application: &ApplicationService,
    view: ClientViewId,
    root: &Path,
    name: &str,
) {
    let runtime_id = String::from("synthetic");
    let binary = root.join("codex");
    fs::write(&binary, CODEX).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    application
        .execute(
            view,
            Command::UpsertRuntimeWithExecution {
                runtime: RuntimeInstance {
                    enabled: true,
                    id: runtime_id,
                    name: name.into(),
                    type_id: RuntimeKind::Codex166,
                    gateway_id: "default".into(),
                    settings: BTreeMap::from([
                        ("binary".into(), binary.display().to_string()),
                        ("nodeBinary".into(), "/usr/bin/false".into()),
                        ("agentDir".into(), home.join(".codex").display().to_string()),
                    ]),
                },
                execution: RuntimeExecution {
                    home: RuntimeHome::Existing {
                        path: home.display().to_string(),
                    },
                    ..Default::default()
                },
            },
        )
        .unwrap();
}
