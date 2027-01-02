use super::*;
use std::os::unix::fs::PermissionsExt;
use velune_test_support::TempRoot;

fn connect_fixture(root: &TempRoot, script: &str) -> CohubSession {
    let helper = root.join("node");
    std::fs::write(&helper, script).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = CohubConfig {
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        node_binary: helper,
        config_dir: None,
        resources_directory: root.to_path_buf(),
        endpoint: Default::default(),
    };
    CohubSession::open(
        &config,
        "cohub",
        CohubOpen::Draft {
            space_id: Some("space"),
            model: None,
        },
    )
    .unwrap()
}

fn send(mode: &str) -> (Result<String>, CohubSession) {
    let root = TempRoot::new("cohub-delivery");
    std::fs::write(root.join("fault"), mode).unwrap();
    let script = r#"#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
for line in sys.stdin:
    request = json.loads(line)
    kind = request['type']
    reply = dict(type='response', id=request['id'], ok=True, data={})
    if kind == 'init':
        print(json.dumps(dict(type='event', event='snapshot', snapshot=dict(messages=[], executions=dict(records=[]), turnRunning=False))), flush=True)
        print(json.dumps(reply), flush=True)
    elif kind == 'send':
        assert request['clientMessageId'] == '95256391-1a9a-43e5-b0d5-f3fe11720b85'
        mode = (root / 'fault').read_text()
        if mode == 'overflow':
            for i in range(400): print(json.dumps(dict(type='event', event='synthetic', n=i)), flush=True)
        elif mode == 'merged_before_ack':
            ids = ['cohub-user:original', 'cohub-user:accepted']
            record = dict(id='cohub-turn:original', kind='UserTurn', membership='Native',
                          message_ids=ids, outcome='failed')
            snapshot = dict(messages=[dict(id=id, role='user', completed=True, blocks=[]) for id in ids],
                            executions=dict(records=[record]), turnRunning=False)
            print(json.dumps(dict(type='event', event='snapshot', snapshot=snapshot)), flush=True)
            reply['data'] = dict(turnId='accepted', turnRunning=True)
            print(json.dumps(reply), flush=True)
            continue
        elif mode in ('accepted', 'ack_only'):
            reply['data'] = dict(turnId='accepted', sessionId='session', spaceId='space', nativeId='cohub:space:session')
            if mode == 'accepted':
                print(json.dumps(dict(type='event', event='snapshot', snapshot={})), flush=True)
            print(json.dumps(reply), flush=True)
            if mode == 'ack_only': continue
        break
"#;
    let mut session = connect_fixture(&root, script);
    assert!(session.record_draft_initiator(ConversationInitiator::Human));
    session
        .begin_prompt(
            CohubPromptKind::Direct,
            CohubPromptSource::Human,
            &TurnInput {
                text: "one send".into(),
                images: vec![],
                effort: None,
                permission_mode: None,
            },
            &[],
            Some("95256391-1a9a-43e5-b0d5-f3fe11720b85"),
        )
        .unwrap();
    (super::super::tests::prompt_result(&mut session), session)
}

#[test]
fn cohub_attachment_staging_preserves_send_and_steer_order() {
    use std::{io::Write, net::TcpListener};

    let root = TempRoot::new("cohub-attachment-order");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(
        root.join("gate"),
        listener.local_addr().unwrap().port().to_string(),
    )
    .unwrap();
    let (connected, gate) = mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let _ = connected.send(stream);
    });
    let mut session = connect_fixture(
        &root,
        r#"#!/usr/bin/python3
import json, pathlib, socket, sys
root = pathlib.Path(__file__).parent
expected = iter([('stage_files', 'first.txt'), ('send', 'first'), ('send', 'second'),
                 ('stage_files', 'third.txt'), ('steer', 'third')])
for line in sys.stdin:
    cmd = json.loads(line)
    kind = cmd['type']
    if kind == 'init':
        data = {}
    elif kind == 'stage_files':
        name = pathlib.Path(cmd['files'][0]).name
        assert (kind, name) == next(expected)
        if name == 'first.txt':
            with socket.create_connection(('127.0.0.1', int((root / 'gate').read_text()))) as gate:
                assert gate.recv(1) == b'!'
        data = [dict(path='/staged/' + name, size=1)]
    else:
        text = cmd['text']
        assert (kind, text) == next(expected)
        staged = None if text == 'second' else [dict(path='/staged/' + text + '.txt', size=1)]
        assert cmd['stagedFiles'] == staged
        data = dict(turnId=text, turnRunning=True)
    print(json.dumps(dict(type='response', id=cmd['id'], ok=True, data=data)), flush=True)
"#,
    );
    let input = |text: &str| TurnInput {
        text: text.into(),
        images: Vec::new(),
        effort: None,
        permission_mode: None,
    };
    let first = session
        .begin_prompt(
            CohubPromptKind::Direct,
            CohubPromptSource::Human,
            &input("first"),
            &[root.join("first.txt")],
            None,
        )
        .unwrap();
    let mut control = gate.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = session
        .begin_prompt(
            CohubPromptKind::Queue { model: None },
            CohubPromptSource::Human,
            &input("second"),
            &[],
            None,
        )
        .unwrap();
    let third = session
        .begin_prompt(
            CohubPromptKind::Steer,
            CohubPromptSource::Human,
            &input("third"),
            &[root.join("third.txt")],
            None,
        )
        .unwrap();
    control.write_all(b"!").unwrap();
    let accepted = super::super::tests::prompt_results(&mut session, 3)
        .into_iter()
        .map(|(ticket, receipt)| (ticket, receipt.unwrap().turn_id))
        .collect::<Vec<_>>();
    assert_eq!(
        accepted,
        [
            (first, "first".into()),
            (second, "second".into()),
            (third, "third".into())
        ]
    );
}

#[test]
fn lost_cohub_receipt_and_event_overflow_are_indeterminate() {
    for mode in ["lost", "overflow"] {
        let (result, session) = send(mode);
        let error = result.unwrap_err();
        assert_eq!(error.code(), "submission_indeterminate", "{mode}: {error}");
        assert!(
            session.terminal_error.is_some(),
            "{mode}: transport must resynchronize"
        );
        if mode == "overflow" {
            assert!(
                error.to_string().contains("interleaved event budget"),
                "{error}"
            );
        }
    }
}

#[test]
fn cohub_acceptance_survives_a_snapshot_refresh_error() {
    let (result, session) = send("accepted");
    assert_eq!(
        result.unwrap_err().code(),
        "submission_accepted_refresh_failed"
    );
    assert_eq!(session.native_id(), Some("cohub:space:session"));
}
#[test]
fn late_ack_for_a_merged_input_cannot_restart_a_failed_execution() {
    let (result, session) = send("merged_before_ack");
    result.unwrap();
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.run_state, RunState::Idle);
    assert!(!snapshot.actions.can_cancel);
    assert_eq!(snapshot.transcript_turns[0].outcome, None);
    assert_eq!(
        snapshot.transcript_turns[1].outcome,
        Some(crate::conversation::TurnOutcome::Failed)
    );
    let seed = CohubResumeSeed::from_snapshot(snapshot, None);
    assert_eq!(seed.basis.settled_turn_ids, ["accepted", "original"]);
}

#[test]
fn first_cohub_ack_identifies_the_snapshot_before_a_stream_update() {
    let (result, session) = send("ack_only");
    assert_eq!(result.unwrap(), "accepted");
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.conversation.id, "cohub:cohub:space:session");
    assert_eq!(snapshot.resource_id.as_deref(), Some("cohub:space:session"));
    assert_eq!(
        snapshot.conversation.initiator,
        Some(ConversationInitiator::Human)
    );
    assert_eq!(snapshot.run_state, RunState::Running);
}

#[test]
fn streaming_a_second_native_turn_preserves_the_previous_reply_and_outcome() {
    let (result, mut session) = send("ack_only");
    result.unwrap();
    session.apply_rpc_event(json!({
        "type": "event", "event": "snapshot", "snapshot": {
            "turnRunning": true, "turnId": "accepted",
            "messages": [
                {"id":"cohub-user:prev", "role":"user", "blocks":[], "completed":true},
                {"id":"cohub-assistant:prev", "role":"assistant", "blocks":[{"kind":"text","text":"first reply"}], "completed":true},
                {"id":"cohub-user:accepted", "role":"user", "blocks":[], "completed":true}
            ],
            "executions": {"records": [
                {"id":"cohub-turn:prev", "kind":"UserTurn", "membership":"Native",
                 "message_ids":["cohub-user:prev","cohub-assistant:prev"], "outcome":"completed"},
                {"id":"cohub-turn:accepted", "kind":"UserTurn", "membership":"Native",
                 "message_ids":["cohub-user:accepted"], "outcome":null}
            ]}
        }
    })).unwrap();
    session.apply_rpc_event(json!({
        "type":"event", "event":"stream_update", "update":{
            "turnRunning":true, "turnId":"accepted",
            "liveAssistantMessage":{"id":"cohub-live:accepted", "role":"assistant",
                                    "blocks":[{"kind":"text","text":"second reply"}], "completed":false}
        }
    })).unwrap();
    let snapshot = session.snapshot().unwrap();
    assert!(
        snapshot
            .messages
            .iter()
            .find(|message| message.id == "cohub-user:prev")
            .unwrap()
            .timestamp_unix_ms
            .is_none()
    );
    let observed = snapshot
        .messages
        .iter()
        .find(|message| message.id == "cohub-live:accepted")
        .unwrap()
        .timestamp_unix_ms;
    assert!(observed.is_some());
    session.apply_rpc_event(json!({
        "type":"event", "event":"stream_update", "update":{
            "turnRunning":true, "turnId":"accepted",
            "liveAssistantMessage":{"id":"cohub-live:accepted","role":"assistant","blocks":[{"kind":"text","text":"second reply extended"}],"completed":false}
        }
    })).unwrap();
    let snapshot = session.snapshot().unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .find(|message| message.id == "cohub-live:accepted")
            .unwrap()
            .timestamp_unix_ms,
        observed
    );
    let turns = &snapshot.transcript_turns;
    assert_eq!(turns.len(), 2);
    assert_eq!(
        turns[0].last_reply().map(|reply| reply.message_id.as_str()),
        Some("cohub-assistant:prev")
    );
    assert_eq!(
        turns[0].outcome,
        Some(crate::conversation::TurnOutcome::Completed)
    );
    assert!(turns[1].is_running);
}

#[test]
fn streaming_maintenance_does_not_reopen_the_previous_user_turn() {
    let (result, mut session) = send("ack_only");
    result.unwrap();
    session.apply_rpc_event(json!({
        "type":"event", "event":"snapshot", "snapshot":{
            "turnRunning":false,
            "messages":[{"id":"cohub-user:accepted", "role":"user", "blocks":[], "completed":true}],
            "executions":{"records":[{"id":"cohub-turn:accepted", "kind":"UserTurn", "membership":"Native",
                "message_ids":["cohub-user:accepted"], "outcome":"completed"}]}
        }
    })).unwrap();
    session
        .apply_rpc_event(json!({
            "type":"event", "event":"stream_update", "update":{
                "turnRunning":true, "turnId":"maintenance", "turnKind":"ContextMaintenance",
                "userMessage":{"id":"cohub-user:maintenance", "role":"system", "completed":true,
                               "blocks":[{"kind":"contextCompaction","text":"compact"}]}
            }
        }))
        .unwrap();
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.run_state, RunState::Running);
    assert_eq!(snapshot.transcript_turns.len(), 1);
    assert!(!snapshot.transcript_turns[0].is_running);
    assert!(
        snapshot
            .execution_ends()
            .contains_key("cohub-user:accepted")
    );
}

#[test]
fn message_time_cohub_recovered_active_turn_stays_unknown() {
    let root = TempRoot::new("cohub-recovered-time");
    let mut session = connect_fixture(
        &root,
        r#"#!/usr/bin/python3
import json, sys
for line in sys.stdin:
    cmd = json.loads(line)
    if cmd['type'] == 'init':
        print(json.dumps(dict(type='event', event='snapshot', snapshot=dict(messages=[], executions=dict(records=[]), turnRunning=True, turnId='restored'))), flush=True)
        print(json.dumps(dict(type='response', id=cmd['id'], ok=True, data={})), flush=True)
"#,
    );
    let active = |turn: &str| {
        json!({
            "type":"event", "event":"stream_update", "update":{
                "turnRunning":true, "turnId":turn,
                "userMessage":{"id":format!("cohub-user:{turn}"),"role":"user","blocks":[],"completed":true},
                "liveAssistantMessage":{"id":format!("cohub-live:{turn}"),"role":"assistant",
                    "blocks":[{"kind":"text","text":"reply"}],"completed":false}
            }
        })
    };
    session.apply_rpc_event(active("restored")).unwrap();
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.messages.len(), 2);
    assert!(
        snapshot
            .messages
            .iter()
            .all(|message| message.timestamp_unix_ms.is_none())
    );
    session.apply_rpc_event(active("new")).unwrap();
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.messages.len(), 2);
    assert!(
        snapshot
            .messages
            .iter()
            .all(|message| message.timestamp_unix_ms.is_some())
    );
}
