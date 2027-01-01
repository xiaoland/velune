use super::*;
use velune_application_api::{ComposerDraftSource, ComposerInputOperation, ComposerInputState};

#[test]
fn subscribed_core_imports_unopened_codex_drafts_once_across_shared_runtimes() {
    let fixture = Fixture::codex();
    fixture.0.executable("codex", r#"#!/usr/bin/env python3
import json, sys
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)
for line in sys.stdin:
    record = json.loads(line)
    if 'id' not in record: continue
    result = {}
    if record['method'] == 'thread/list' or record['method'] == 'project/list':
        result = {'data': [], 'nextCursor': None}
    elif record['method'] == 'thread/read':
        id = record['params']['threadId']
        thread = {'id': id, 'cwd': '.', 'name': 'Unopened title'}
        if id.endswith('2'): thread['source'] = {'subAgent': 'review'}
        if id.endswith('3'): thread['path'] = '/archived_sessions/thread.jsonl'
        if id.endswith('4'):
            print(json.dumps({'id': record['id'], 'error': {'code': -32600, 'message': 'thread not loaded: '+id}}), flush=True)
            continue
        if id.endswith('5'): del thread['name']
        result = {'thread': thread}
    print(json.dumps({'id': record['id'], 'result': result}), flush=True)
"#);
    let home = fixture.0.dir("native");
    let db = rusqlite::Connection::open(home.join(".codex-global-state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE settings (scope TEXT, key TEXT, value TEXT);")
        .unwrap();
    let keys = (1..=5)
        .map(|n| {
            (
                format!("local:00000000-0000-7000-8000-00000000000{n}"),
                serde_json::json!({"prompt": format!("draft {n}")}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    db.execute(
        "INSERT INTO settings VALUES ('atom', 'composer-prompt-drafts-v2', ?1)",
        [serde_json::Value::Object(keys).to_string()],
    )
    .unwrap();
    let options = Options {
        home_directory: fixture.0.join("app"),
        resources_directory: fixture.0.to_path_buf(),
    };
    let mut application = Application::open(options.clone()).unwrap();
    for id in ["first", "second"] {
        let mut runtime = codex_control_runtime(&fixture, id);
        runtime.settings.insert(
            "nodeBinary".into(),
            fixture
                .0
                .executable("node", "#!/bin/sh\nprintf 'v24.0.0\\n'\n")
                .display()
                .to_string(),
        );
        application
            .runtime
            .upsert_runtime_with_execution(
                runtime,
                crate::RuntimeExecution {
                    home: crate::RuntimeHome::Existing {
                        path: fixture.0.display().to_string(),
                    },
                    ..Default::default()
                },
            )
            .unwrap();
    }
    drop(application);
    let app = ApplicationService::open(options).unwrap();
    let view = ClientViewId("draft-observer".into());
    let read = || -> ComposerInputState {
        let Response::ManageComposerInputs(update) = app
            .execute(
                view.clone(),
                Command::ManageComposerInputs {
                    operation: ComposerInputOperation::Read {
                        since_revision: None,
                    },
                },
            )
            .unwrap()
        else {
            panic!("composer directory")
        };
        update.state.unwrap()
    };
    let initial = read();
    assert!(initial.drafts.is_empty());
    // Opening the service and reading the directory must not start the sampler.
    std::thread::sleep(Duration::from_millis(3200));
    assert_eq!(read(), initial);
    let deadline = Instant::now() + Duration::from_secs(12);
    let state = loop {
        let _ = app
            .execute(
                view.clone(),
                Command::AwaitChanges {
                    list: None,
                    composer: Some(initial.revision),
                    conversations: vec![],
                    topics: vec![],
                    wait_ms: 1000,
                },
            )
            .unwrap();
        let state = read();
        if !state.drafts.is_empty() {
            break state;
        }
        assert!(Instant::now() < deadline, "unopened drafts did not arrive");
    };
    assert_eq!(state.drafts.len(), 2);
    assert!(
        state
            .drafts
            .iter()
            .all(|draft| draft.source == ComposerDraftSource::Codex)
    );
    assert!(
        state
            .drafts
            .iter()
            .any(|draft| draft.conversation_title.as_deref() == Some("Unopened title"))
    );
    assert!(
        state
            .drafts
            .iter()
            .any(|draft| draft.conversation_title.is_none())
    );
    assert_eq!(
        state
            .inputs
            .iter()
            .filter(|input| input.content.text.starts_with("draft "))
            .count(),
        2
    );
}
