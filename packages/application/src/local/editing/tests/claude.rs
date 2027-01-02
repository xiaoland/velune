use super::*;

#[cfg(unix)]
#[test]
fn claude_message_edits_reconcile_and_recheck_native_history() {
    use std::{io::Write, os::unix::fs::PermissionsExt};

    let root = std::env::temp_dir().join(format!("velune-claude-edit-{}", crate::new_record_key()));
    let native = root.join("native");
    let project = native.join("projects/synthetic");
    std::fs::create_dir_all(&project).unwrap();
    let session_id = "22f06040-64f4-4337-aa3d-92003f66d522";
    let conversation_id = format!("claude:{session_id}");
    let source_path = project.join(format!("{session_id}.jsonl"));
    let first = "11ecfe36-0fa6-418c-802a-f4e73bc1df18";
    let preserved = "7eec1f1b-a1a0-484b-9fae-9dd67de7a3db";
    let edited = "9ea2f82e-5ebd-4b2d-a2c2-454e27f0111b";
    let discarded = "1a96a108-e251-4601-ab9a-88db2cc4eebc";
    let record = |role: &str, id: &str, parent: Option<&str>, text: &str| {
        json!({"type":role,"uuid":id,"parentUuid":parent,"sessionId":session_id,
                "cwd":root,"timestamp":"2026-11-01T00:00:00Z",
                "message":{"role":role,"id":"api-message-id","stop_reason":"end_turn",
                    "content":[{"type":"text","text":text}]}})
    };
    let mut file = std::fs::File::create(&source_path).unwrap();
    for entry in [
        record("user", first, None, "first prompt"),
        record("assistant", preserved, Some(first), "first reply"),
        record("user", edited, Some(preserved), "selected prompt"),
        record("assistant", discarded, Some(edited), "reply later replaced"),
    ] {
        writeln!(file, "{entry}").unwrap();
    }
    let cli = root.join("claude");
    std::fs::write(&cli, r#"#!/usr/bin/python3
import json,pathlib,sys
root=pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('2.1.286 (Claude Code)');sys.exit(0)
for line in sys.stdin:
    req=json.loads(line)
    if req['type']=='control_request':
        print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':req['request_id'],'response':{'models':[],'mcpServers':[]}}}),flush=True)
        if req['request']['subtype']=='interrupt':
            root.joinpath('interrupted').touch()
            print(json.dumps({'type':'result','subtype':'success','is_error':False,'terminal_reason':'aborted_tools'}),flush=True)
            print(json.dumps({'type':'system','subtype':'session_state_changed','state':'idle'}),flush=True)
    elif req['type']=='user':
        if '--resume-session-at' not in sys.argv:
            continue
        position=sys.argv[sys.argv.index('--resume-session-at')+1]
        root.joinpath('sent').write_text(position+'\n'+req['message']['content'][-1]['text'])
        print(json.dumps({'type':'result','subtype':'success','is_error':False}),flush=True)
        print(json.dumps({'type':'system','subtype':'session_state_changed','state':'idle'}),flush=True)
"#).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.join("app"),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "claude".into(),
        name: "Synthetic Claude".into(),
        type_id: RuntimeKind::ClaudeCode,
        gateway_id: String::new(),
        settings: serde_json::from_value(json!({"binary":cli,"agentDir":native})).unwrap(),
    }];
    let history = core.read_history("claude", &conversation_id).unwrap();
    core.present_history(history, None);
    let before = core.current_snapshot().unwrap();
    let revision = core.edit_revision(&before).unwrap();
    core.replace_handoff_compaction_events(vec![
        super::super::super::handoff_events::HandoffCompactionEvent {
            work_id: "local-receipt".into(),
            conversation_id: conversation_id.clone(),
            physical_runtime_id: "claude".into(),
            physical_native_id: session_id.into(),
            source_anchor: Some(Some(discarded.into())),
            state: super::super::super::handoff_events::HandoffCompactionState::Ready,
        },
    ]);
    let decorated = core.current_snapshot().unwrap();
    assert_eq!(decorated.messages.len(), before.messages.len() + 1);
    assert_eq!(core.edit_revision(&decorated).unwrap(), revision);
    core.read_edit_sources(&decorated, None).unwrap();

    let edit = |core: &mut CoreRuntime, revision: &str, placement| {
        core.edit_message_for_test(
            "claude",
            &conversation_id,
            edited,
            placement,
            None,
            Some(revision),
            None,
            crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "replacement".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
            },
            None,
        )
    };
    let wait_for_turn = |core: &mut CoreRuntime| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while core.turn_running() && std::time::Instant::now() < deadline {
            core.drain_sessions().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!core.turn_running());
    };
    let reload_fixture = |core: &mut CoreRuntime| {
        // This CLI does not persist accepted edits. A cold reopen restores
        // the fixture's original journal for the next independent edit.
        core.invalidate_execution().unwrap();
        core.open_conversation("claude", &conversation_id).unwrap();
        assert!(
            core.current_snapshot()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.id == edited)
        );
    };

    edit(core, &revision, EditPlacement::InPlace).unwrap();
    wait_for_turn(core);
    assert_eq!(
        std::fs::read_to_string(root.join("sent")).unwrap(),
        format!("{preserved}\nreplacement")
    );
    std::fs::remove_file(root.join("sent")).unwrap();

    core.prepare_with_selection(before.clone(), None, false)
        .unwrap();
    let runtime = core
        .resolve_runtime_address("claude")
        .configured_instance()
        .unwrap()
        .clone();
    let options = core
        .resolve_edit_prompt_options(&runtime, None, None, None, false)
        .unwrap();
    core.send_edit_prompt(EditPrompt {
        runtime_id: "claude".into(),
        message: super::super::super::attachments::PreparedMessage::text("still processing"),
        options,
    })
    .unwrap();
    let running = core.current_snapshot().unwrap();
    let running_revision = core.edit_revision(&running).unwrap();
    let failure =
        crate::Failure::from(edit(core, &running_revision, EditPlacement::InPlace).unwrap_err());
    assert_eq!(failure.phase, "source_read");
    assert!(core.turn_running());
    assert!(!root.join("interrupted").exists());
    core.cancel("claude").unwrap();
    wait_for_turn(core);
    assert!(root.join("interrupted").exists());

    let mut old_projection = before.clone();
    old_projection.messages.pop();
    old_projection.messages[1].id = "api-message-id".into();
    core.prepare_with_selection(old_projection, None, false)
        .unwrap();
    assert!(matches!(core.session.active_state, ActiveState::Native(_)));
    let stale = core.current_snapshot().unwrap();
    let stale_revision = core.edit_revision(&stale).unwrap();
    edit(core, &stale_revision, EditPlacement::InPlace).unwrap();
    wait_for_turn(core);
    assert_eq!(
        std::fs::read_to_string(root.join("sent")).unwrap(),
        format!("{preserved}\nreplacement")
    );
    let replaced = core.current_snapshot().unwrap();
    assert!(replaced.messages.iter().all(|message| message.id != edited));
    core.open_conversation("claude", &conversation_id).unwrap();
    let reopened = core.current_snapshot().unwrap();
    assert!(core.session.retains_claude_connection());
    assert_eq!(core.edit_revision(&reopened), core.edit_revision(&replaced));
    reload_fixture(core);
    std::fs::remove_file(root.join("sent")).unwrap();

    let new_id = "9f8213d8-587d-46c0-a016-f662e5296a46";
    writeln!(
        file,
        "{}",
        record("user", new_id, Some(discarded), "external prompt")
    )
    .unwrap();
    let failure = crate::Failure::from(edit(core, &revision, EditPlacement::InPlace).unwrap_err());
    assert_eq!(failure.code, "edit_history_changed");
    assert_eq!(failure.phase, "source_read");
    assert!(!root.join("sent").exists());

    let refreshed = core.current_snapshot().unwrap();
    let confirmed = core.edit_revision(&refreshed).unwrap();
    assert_ne!(revision, confirmed);
    let source = std::fs::read(&source_path).unwrap();
    for placement in [EditPlacement::InPlace, EditPlacement::Fork] {
        edit(core, &confirmed, placement).unwrap();
        wait_for_turn(core);
        assert_eq!(
            std::fs::read_to_string(root.join("sent")).unwrap(),
            format!("{preserved}\nreplacement")
        );
        let result = core.current_snapshot().unwrap();
        assert_eq!(
            result.conversation.id == conversation_id,
            placement == EditPlacement::InPlace
        );
        assert!(result.messages.iter().all(|message| message.id != edited
            && message.id != discarded
            && message.id != new_id));
        assert_eq!(std::fs::read(&source_path).unwrap(), source);
        if placement == EditPlacement::InPlace {
            reload_fixture(core);
            std::fs::remove_file(root.join("sent")).unwrap();
        }
    }
    app.close_stopping_work().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn claude_delete_rebuilds_without_send_and_preserves_repeated_identity_after_reload() {
    for (truncate_to_empty, external_change) in [(false, false), (true, false), (false, true)] {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("velune-claude-delete-{}", crate::new_record_key()));
        std::fs::create_dir_all(&root).unwrap();
        let cli = root.join("claude");
        std::fs::write(&cli, r#"#!/usr/bin/python3
import sys,json,pathlib
root=pathlib.Path(__file__).parent
if '--version' in sys.argv:
    count=root.joinpath('version-count')
    nth=int(count.read_text())+1 if count.exists() else 1
    count.write_text(str(nth))
    marker=root.joinpath('mutate-during-import')
    if marker.exists() and nth==3:
        original=pathlib.Path(marker.read_text())
        records=[json.loads(row) for row in original.read_text().splitlines()]
        next(row for row in reversed(records) if row.get('type')=='user')['message']['content']=[{'type':'text','text':'external source change'}]
        original.write_text(''.join(json.dumps(row)+'\n' for row in records))
    print('2.1.286 (Claude Code)');sys.exit(0)
for line in sys.stdin:
    request=json.loads(line)
    if request.get('type')=='user':
        if not root.joinpath('allow-send').exists():
            root.joinpath('unexpected-send').write_text(line);sys.exit(1)
        import uuid,datetime
        native_id=sys.argv[sys.argv.index('--resume')+1] if '--resume' in sys.argv else sys.argv[sys.argv.index('--session-id')+1]
        path=next(root.joinpath('native','projects').glob('*/'+native_id+'.jsonl'))
        records=[json.loads(row) for row in path.read_text().splitlines()]
        parent=records[-1].get('uuid') if records else None
        now=datetime.datetime.now(datetime.timezone.utc).isoformat()
        user={'type':'user','uuid':str(uuid.uuid4()),'parentUuid':parent,'timestamp':now,'cwd':str(root),'sessionId':native_id,'message':request['message']}
        reply={'type':'assistant','uuid':str(uuid.uuid4()),'parentUuid':user['uuid'],'timestamp':now,'cwd':str(root),'sessionId':native_id,'message':{'role':'assistant','content':[{'type':'text','text':'explicit reply'}]}}
        with path.open('a') as stream: stream.write(json.dumps(user)+'\n'+json.dumps(reply)+'\n')
        root.joinpath('explicit-send').write_text(line)
        for record in [reply,{'type':'result','subtype':'success','is_error':False,'session_id':native_id},{'type':'system','subtype':'session_state_changed','state':'idle'}]: print(json.dumps(record),flush=True)
        continue
    if request.get('type')=='control_request':
        response={'models':[{'value':'synthetic','displayName':'Synthetic'}],'mcpServers':[],'errors':{}}
        print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':request['request_id'],'response':response}}),flush=True)
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = root.join("native");
        std::fs::create_dir_all(&config).unwrap();
        let context = serde_json::from_value(json!({"messages":[
            {"role":"user","content":[{"type":"text","text":"duplicate"}]},
            {"role":"assistant","content":[{"type":"text","text":"first reply"}]},
            {"role":"user","content":[{"type":"text","text":"duplicate"}]},
            {"role":"assistant","content":[{"type":"text","text":"second reply"}]},
            {"role":"user","content":[{"type":"text","text":"last user"}]},
            {"role":"assistant","content":[{"type":"text","text":"last reply"}]}
        ]}))
        .unwrap();
        let imported = velune_agent_runtime::import::import_claude_conversation(
            &velune_agent_runtime::execution::ExecutionTarget::Local,
            &config,
            &root,
            &context,
            "2.1.286",
        )
        .unwrap();
        let velune_agent_runtime::import::ImportedConversation::ClaudeCode { session_id } =
            imported
        else {
            panic!("Claude import")
        };
        let mut application = crate::Application::open(crate::Options {
            home_directory: root.join("app"),
            resources_directory: root.clone(),
        })
        .unwrap();
        let core = &mut application.runtime;
        core.runtime_instances = vec![RuntimeInstance {
            enabled: true,
            id: "claude".into(),
            name: "Synthetic".into(),
            type_id: RuntimeKind::ClaudeCode,
            gateway_id: String::new(),
            settings: serde_json::from_value(json!({"binary":cli,"agentDir":config})).unwrap(),
        }];
        let id = format!("claude:{session_id}");
        core.index_history(&core.runtime_instances[0].clone())
            .unwrap();
        let source = core.read_history("claude", &id).unwrap();
        let original_users: Vec<String> = source
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(original_users.len(), 3);
        core.session.active_state = ActiveState::History(Box::new(source));
        let view = core.current_snapshot().unwrap();
        let revision = core.edit_revision(&view).unwrap();
        if external_change {
            let project = std::fs::read_dir(config.join("projects"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let original = project.join(format!("{session_id}.jsonl"));
            std::fs::write(
                root.join("mutate-during-import"),
                original.to_string_lossy().as_bytes(),
            )
            .unwrap();
            let result =
                core.delete_user_message("claude", &id, &original_users[1], false, &revision);
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("会话已在编辑期间改变")
            );
            assert_eq!(
                std::fs::read_to_string(root.join("version-count")).unwrap(),
                "3"
            );
            let sources: Vec<_> = std::fs::read_dir(project)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
                .collect();
            assert_eq!(
                sources.len(),
                1,
                "failed deletion must discard only its newly owned native import"
            );
            assert_eq!(sources[0].path(), original);
            assert!(
                std::fs::read_to_string(&original)
                    .unwrap()
                    .contains("external source change")
            );
            assert!(
                core.repository
                    .load_conversation_links()
                    .unwrap()
                    .is_empty()
            );
            assert!(!root.join("unexpected-send").exists());
            application.close_stopping_work().unwrap();
            drop(application);
            std::fs::remove_dir_all(root).unwrap();
            continue;
        }
        if truncate_to_empty {
            core.delete_user_message("claude", &id, &original_users[0], true, &revision)
                .unwrap();
            let view = core.current_snapshot().unwrap();
            assert_eq!(view.conversation.id, id);
            assert_eq!(
                view.messages
                    .iter()
                    .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                    .count(),
                0
            );
            let link = core.repository.load_conversation_links().unwrap().remove(0);
            let (fresh, projection) = core.read_link(&link).unwrap();
            core.session.active_state = ActiveState::History(Box::new(fresh));
            core.session.logical_projection = Some(projection);
            assert_eq!(core.current_snapshot().unwrap().conversation.id, id);
            assert!(!root.join("unexpected-send").exists());
            application.close_stopping_work().unwrap();
            drop(application);
            std::fs::remove_dir_all(root).unwrap();
            continue;
        }
        core.delete_user_message("claude", &id, &original_users[1], false, &revision)
            .unwrap();
        assert!(!root.join("unexpected-send").exists());
        let view = core.current_snapshot().unwrap();
        assert_eq!(view.conversation.id, id);
        assert_eq!(
            view.messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count(),
            2
        );
        assert_eq!(
            view.messages
                .iter()
                .filter(|m| m.role == MessageRole::Assistant)
                .count(),
            3
        );
        for reply in view
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
        {
            assert!(view.transcript_items.iter().any(|item| matches!(item,
                    crate::conversation::TranscriptItem::Message { message_id, .. } if message_id == &reply.id
                )), "retained reply must remain directly visible: {}", reply.id);
        }
        assert!(
            !view
                .messages
                .iter()
                .any(|message| message.id.ends_with(":boundary")),
            "same-runtime rebuild must not invent a handoff"
        );

        assert!(
            core.delete_user_message("claude", &id, &original_users[0], false, &revision)
                .is_err()
        );
        let links = core.repository.load_conversation_links().unwrap();
        assert_eq!(links, core.conversation_links);
        core.session.logical_projection = None;
        let (fresh, projection) = core.read_link(&links[0]).unwrap();
        core.session.active_state = ActiveState::History(Box::new(fresh));
        core.session.logical_projection = Some(projection);
        check_repeated_deletion_after_reload(core, &root, id, &original_users);
        core.shutdown_active().unwrap();
        application.close_stopping_work().unwrap();
        drop(application);
        std::fs::remove_dir_all(root).unwrap();
    }
}

fn check_repeated_deletion_after_reload(
    core: &mut CoreRuntime,
    root: &std::path::Path,
    id: String,
    original_users: &[String],
) {
    let before_second_delete = std::fs::read(root.join("app/conversation-links.json")).unwrap();
    let first = super::super::super::continuation::display_id(0, &original_users[0]);
    let view = core.current_snapshot().unwrap();
    assert!(core.deletion_source(&view, &first).is_some());
    core.delete_user_message(
        "claude",
        &id,
        &first,
        false,
        &core.edit_revision(&view).unwrap(),
    )
    .unwrap();
    let view = core.current_snapshot().unwrap();
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        1
    );
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        3
    );
    assert!(
        std::fs::read_dir(root.join("app/conversation-edits"))
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| std::fs::read(entry.path())
                .is_ok_and(|bytes| bytes == before_second_delete)),
        "exact pre-delete association bytes must be recoverable"
    );
    let last = super::super::super::continuation::display_id(0, &original_users[2]);
    core.delete_user_message(
        "claude",
        &id,
        &last,
        true,
        &core.edit_revision(&view).unwrap(),
    )
    .unwrap();
    let view = core.current_snapshot().unwrap();
    assert_eq!(view.conversation.id, id);
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        0
    );
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        2
    );
    assert!(
        !view
            .messages
            .iter()
            .any(|message| message.id.ends_with(":boundary")),
        "truncation must not leave recovery segment boundaries"
    );
    assert!(!root.join("unexpected-send").exists());
    std::fs::write(root.join("allow-send"), "authorized synthetic turn").unwrap();
    core.send_turn(super::super::super::conversations::TurnRequest {
        question_id: None,
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        source_runtime_id: "claude".into(),
        conversation_id: id.clone(),
        runtime_id: "claude".into(),
        selection: Some(crate::ModelSelection::Native {
            provider_id: None,
            model_id: "synthetic".into(),
        }),
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: "explicit new user".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
        },
    })
    .unwrap();
    for _ in 0..100 {
        core.sync_projection().unwrap();
        if !core.turn_running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!core.turn_running());
    assert!(root.join("explicit-send").exists());
    let view = core.current_snapshot().unwrap();
    assert_eq!(view.conversation.id, id);
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        1
    );
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        3
    );
    core.invalidate_execution().unwrap();
    let link = core.repository.load_conversation_links().unwrap().remove(0);
    let (fresh, projection) = core.read_link(&link).unwrap();
    core.session.active_state = ActiveState::History(Box::new(fresh));
    core.session.logical_projection = Some(projection);
    let view = core.current_snapshot().unwrap();
    let newest = view
        .messages
        .iter()
        .find(|m| m.role == MessageRole::User)
        .unwrap()
        .id
        .clone();
    core.delete_user_message(
        "claude",
        &id,
        &newest,
        false,
        &core.edit_revision(&view).unwrap(),
    )
    .unwrap();
    let view = core.current_snapshot().unwrap();
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        0
    );
    assert_eq!(
        view.messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        3
    );
}

#[cfg(unix)]
#[test]
fn claude_fork_rebuilds_only_the_selected_execution_after_manual_compaction() {
    use std::os::unix::fs::PermissionsExt;
    let root = velune_test_support::TempRoot::new("claude-manual-compaction-fork");
    let project = root.dir("native/projects/synthetic");
    let session_id = "22f06040-64f4-4337-aa3d-92003f66d522";
    let conversation_id = format!("claude:{session_id}");
    let source = project.join(format!("{session_id}.jsonl"));
    let cli = root.join("claude");
    std::fs::write(&cli, r#"#!/usr/bin/python3
import sys,json,pathlib
if '--version' in sys.argv:
    print('2.1.327 (Claude Code)');sys.exit(0)
for line in sys.stdin:
    req=json.loads(line)
    if req['type']=='control_request':
        print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':req['request_id'],'response':{'models':[],'mcpServers':[]}}}),flush=True)
    elif req['type']=='user':
        pathlib.Path(__file__).with_name('unexpected-send').touch()
"#).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let message = |role: &str, id: &str, parent: Option<&str>, text: &str| {
        json!({"type":role, "uuid":id, "parentUuid":parent,"sessionId":session_id,"cwd":root.path(),
            "message":{"role":role,"id":id,"stop_reason":"end_turn","model":"test",
                       "content":[{"type":"text","text":text}]}})
    };
    let mut summary = message("user", "summary", Some("compact"), "later compression");
    summary["isCompactSummary"] = json!(true);
    let mut first = message("user", "first", None, "early input");
    first["message"]["content"].as_array_mut().unwrap().insert(0,
        json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}));
    let records = [
        first,
        json!({"type":"attachment","uuid":"journal","parentUuid":"first","attachment":{
            "type":"queued_command","commandMode":"prompt","source_uuid":"steer",
            "delivery_id":"delivery","prompt":"more detail"}}),
        message("assistant", "reply", Some("journal"), "selected answer"),
        json!({"type":"system","subtype":"compact_boundary","parentUuid":null,
            "uuid":"compact","logicalParentUuid":"reply","compactMetadata":{"trigger":"manual"}}),
        summary,
        message("user", "later", Some("summary"), "later input"),
        message("assistant", "later-answer", Some("later"), "later answer"),
    ];
    let bytes = records.iter().map(|r| format!("{r}\n")).collect::<String>();
    std::fs::write(&source, &bytes).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.join("app"),
        resources_directory: root.path().to_owned(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "claude".into(),
        name: "Synthetic".into(),
        type_id: RuntimeKind::ClaudeCode,
        gateway_id: String::new(),
        settings: serde_json::from_value(json!({"binary":cli,"agentDir":root.join("native")}))
            .unwrap(),
    }];
    let mut live = (*core.read_history("claude", &conversation_id).unwrap()).clone();
    live.messages[0].blocks[0] = MessageBlock::Image {
        media_type: Some("image/png".into()),
        source: crate::conversation::ImageSource::sent_file(
            "removed.png".into(),
            b"\x89PNG\r\n\x1a\n",
        ),
    };
    core.present_history(live, None);
    let current = core.current_snapshot().unwrap();
    assert!(
        !current
            .transcript_turns
            .iter()
            .find(|turn| turn.user_message_id == "first")
            .unwrap()
            .can_fork
    );
    assert!(
        current
            .transcript_turns
            .iter()
            .find(|turn| turn.user_message_id == "steer")
            .unwrap()
            .can_fork
    );
    assert!(
        core.fork_message("claude", &conversation_id, "first")
            .is_err()
    );
    std::fs::write(&source, bytes.replace("iVBORw0KGgo=", "iVBORw0KGgs=")).unwrap();
    assert!(
        core.fork_message("claude", &conversation_id, "steer")
            .is_err()
    );
    std::fs::write(&source, bytes.replace("early input", "changed input")).unwrap();
    let translated = core
        .prepare_translation(
            current.clone(),
            "steer",
            "claude",
            super::super::translation::TranslationAction::Fork { selection: None },
        )
        .unwrap();
    assert!(
        matches!(translated.load(), Err(RuntimeError::Contract(failure))
        if failure.code == "fork_source_changed")
    );
    assert!(
        core.fork_message("claude", &conversation_id, "steer")
            .is_err()
    );
    assert_eq!(
        core.current_snapshot().unwrap().conversation.id,
        conversation_id
    );
    std::fs::write(&source, &bytes).unwrap();
    core.fork_message("claude", &conversation_id, "steer")
        .unwrap();
    let copy = core.current_snapshot().unwrap();
    assert_ne!(copy.conversation.id, conversation_id);
    let reopened = core.read_history("claude", &copy.conversation.id).unwrap();
    for view in [&copy, &*reopened] {
        assert!(view.messages[0].same_input_content(&current.messages[0]));
        assert_eq!(
            view.messages.iter().map(message_text).collect::<Vec<_>>(),
            ["early input", "more detail", "selected answer"]
        );
        let end = view.execution_ends();
        assert_eq!(end.len(), 1);
        assert!(end.contains_key(view.messages[1].id.as_str()));
    }
    assert!(!root.join("unexpected-send").exists());
    assert_eq!(std::fs::read_to_string(&source).unwrap(), bytes);
    app.close_stopping_work().unwrap();
}

mod resend;
