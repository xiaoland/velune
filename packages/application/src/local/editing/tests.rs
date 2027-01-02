use super::*;

mod attachment_evidence;
mod claude;
mod codex;
mod links;
mod mutation_preconditions;
mod pi_fallback;
mod pi_resend;
mod pi_sdk;

impl CoreRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "Match the production edit command and its explicit preconditions"
    )]
    pub(in crate::local) fn edit_message_for_test(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        placement: EditPlacement,
        target_runtime_id: Option<&str>,
        expected_revision: Option<&str>,
        selection: Option<crate::ModelSelection>,
        turn: crate::ComposedTurn,
        staged: Option<crate::local::attachments::StagedAttachments>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let read = self.prepare_edit_read(
            runtime_id,
            conversation_id,
            message_id,
            placement,
            target_runtime_id,
            expected_revision,
        )?;
        let loaded = read.map(|read| read.load()).transpose()?;
        self.set_edit_read(loaded);
        let result = self.edit_message_with_revision(
            runtime_id,
            conversation_id,
            message_id,
            placement,
            target_runtime_id,
            expected_revision,
            selection,
            turn,
            staged,
        );
        self.set_edit_read(None);
        result
    }
}

fn settled_edit_snapshot(core: &mut CoreRuntime) -> ConversationSnapshot {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        let view = core.current_snapshot().unwrap();
        if view.actions.input_access != crate::conversation::InputAccess::CheckingControl {
            return view;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "control check did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn mcp_fork_admission(
    core: &mut CoreRuntime,
    conversation_id: &str,
    message_id: &str,
) -> velune_mcp::Result {
    use crate::local::collaboration::{McpCaller, McpMutation, McpMutationPlan};
    use velune_mcp::{Conversation, Object, Reference, Scope};

    let device = "history-plan-test";
    core.bind_mcp_device(device.into());
    let caller = McpCaller::remote("history-plan".into(), Scope::Device);
    let plan = core.prepare_mcp_mutation(
        &caller,
        Conversation::Fork {
            conversation_ref: Reference::new(device, Object::Conversation(conversation_id.into()))
                .to_string(),
            message_id: message_id.into(),
            idempotency_key: Some(format!("fork-{message_id}")),
            submission_token: None,
        },
    )?;
    match plan {
        McpMutationPlan::Run(_, McpMutation::Fork(_)) => Ok(json!({"state":"planned"})),
        McpMutationPlan::Reply(result) => result,
        _ => panic!("expected a fork plan"),
    }
}

#[test]
fn edit_revision_only_tracks_user_messages() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root =
        std::env::temp_dir().join(format!("velune-edit-cache-{:x}", u64::from_le_bytes(nonce)));
    std::fs::create_dir(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    let mut view: ConversationSnapshot = serde_json::from_value(json!({
            "revision":1,
            "conversation":{"id":"pi:cache","runtimeId":"pi","title":{"source":"native","text":"Cache"},
                "canRename":false,"canDelete":false},
            "contextRuntimeId":"pi","runState":"idle",
            "messages":[
                {"id":"u1","role":"user","completed":true,"blocks":[{"kind":"text","text":"first"}]},
                {"id":"a1","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"history"}]},
                {"id":"u2","role":"user","completed":true,"blocks":[{"kind":"text","text":"next"}]},
                {"id":"a2","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"reply"}]}
            ],
            "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
            "actions":{"inputAccess":"editable","canSend":true,"canCancel":false,"canSwitch":true}
        })).unwrap();
    core.session.active_state = ActiveState::History(Box::new(view.clone().into()));
    let token = core.edit_revision(&view).unwrap();
    let mut with_diagnostic = view.clone();
    with_diagnostic.messages.push(Message {
        id: "pi-diagnostic-local".into(),
        role: MessageRole::System,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        completed: true,
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
        blocks: vec![MessageBlock::Notice {
            text: "synthetic extension failure".into(),
        }],
    });
    assert_eq!(
        core.edit_revision(&with_diagnostic).as_deref(),
        Some(token.as_str())
    );
    core.check_edit_revision(&with_diagnostic, Some(&token))
        .unwrap();
    view.run_state = RunState::Running;
    view.revision += 1;
    let token = core.edit_revision(&view).unwrap();
    view.messages[3].blocks = vec![MessageBlock::Text {
        text: "streamed reply".into(),
    }];
    if let ActiveState::History(raw) = &mut core.session.active_state {
        raw.revision += 1;
    }
    assert_eq!(core.edit_revision(&view).as_deref(), Some(token.as_str()));
    core.check_edit_revision(&view, Some(&token)).unwrap();
    let mut other_conversation = view.clone();
    other_conversation.conversation.id = "pi:another-conversation".into();
    assert!(
        core.check_edit_revision(&other_conversation, Some(&token))
            .is_err()
    );
    view.messages[1].blocks = vec![MessageBlock::Text {
        text: "changed settled history".into(),
    }];
    assert!(core.check_edit_revision(&view, Some(&token)).is_ok());
    assert_eq!(core.edit_revision(&view).as_deref(), Some(token.as_str()));
    let mut changed_user = view.clone();
    changed_user.messages[2].blocks = vec![MessageBlock::Text {
        text: "changed user input".into(),
    }];
    assert!(
        core.check_scoped_edit_revision(&changed_user, Some(&token), Some("u2"), false)
            .is_err()
    );
    let mut appended = view.clone();
    let mut user = view.messages[2].clone();
    user.id = "u3".into();
    appended.messages.push(user);
    assert!(
        core.check_scoped_edit_revision(&appended, Some(&token), Some("u2"), false)
            .is_err()
    );
    assert!(
        core.check_scoped_edit_revision(&appended, Some(&token), Some("u2"), true)
            .is_ok()
    );
    let segment = crate::config::ConversationSegmentReference {
        excluded_message_ids: Vec::new(),
        message_origins: BTreeMap::new(),
        runtime_instance_id: "pi".into(),
        runtime_type_id: RuntimeKind::Pi,
        native_conversation_id: "pi:cache".into(),
        cwd: None,
        cutoff: None,
        handoff: None,
        imported: None,
        deleted: false,
    };
    let mut linked = view.clone();
    linked.run_state = RunState::Idle;
    let mut native_system = with_diagnostic.messages.last().unwrap().clone();
    native_system.id = "pi:cache:system:0".into();
    linked.messages.push(native_system);
    let mut linked_diagnostic = linked.clone();
    linked_diagnostic
        .messages
        .push(with_diagnostic.messages.last().unwrap().clone());
    for snapshot in [&mut linked, &mut linked_diagnostic] {
        super::super::continuation::namespace_associations(snapshot, 2);
        snapshot.messages =
            super::super::continuation::verify_segment(&segment, &snapshot.messages)
                .unwrap()
                .display(2);
    }
    let linked_token = core.edit_revision(&linked).unwrap();
    assert_eq!(
        core.edit_revision(&linked_diagnostic).as_deref(),
        Some(linked_token.as_str())
    );
    core.check_edit_revision(&linked_diagnostic, Some(&linked_token))
        .unwrap();
    assert!(same_edit_history(&linked, &linked_diagnostic.messages));
    let mut changed = linked_diagnostic.clone();
    changed
        .messages
        .iter_mut()
        .find(|message| message.id == "segment-2:pi:cache:system:0")
        .unwrap()
        .blocks
        .clear();
    assert!(
        core.check_edit_revision(&changed, Some(&linked_token))
            .is_ok()
    );
    assert!(same_edit_history(&linked, &changed.messages));
    changed = linked_diagnostic.clone();
    changed.messages[0].branch_point = Some("external branch".into());
    assert!(
        core.check_edit_revision(&changed, Some(&linked_token))
            .is_ok()
    );
    assert!(same_edit_history(&linked, &changed.messages));
    changed = linked_diagnostic;
    changed.messages[0].id = "segment-2:pi-diagnostic-forged-user".into();
    assert!(
        core.check_edit_revision(&changed, Some(&linked_token))
            .is_err()
    );
    assert!(!same_edit_history(&linked, &changed.messages));
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fork_names_are_distinct_without_stacking_suffixes() {
    let titles = vec!["Work".into(), "Work (1)".into(), "Work (3)".into()];
    assert_eq!(fork_title("Work", &titles), "Work (2)");
    assert_eq!(fork_title("Work (3)", &titles), "Work (4)");
    assert_eq!(fork_title("Work (2)", &titles), "Work (4)");
    assert_eq!(fork_title("Work (draft)", &[]), "Work (draft) (1)");
}

#[test]
fn invalid_edits_and_unavailable_forks_leave_running_source_untouched() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-edit-admission-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir(&root).unwrap();
    let helper = root.join("rpc.py");
    std::fs::write(&helper, r#"
import json, pathlib, sys
for line in sys.stdin:
    request = json.loads(line)
    mutating = request['type'] in ('abort', 'fork', 'clone', 'new_session', 'switch_session') or (
        request['type'] == 'prompt' and request.get('message', '').startswith('/velune-rewind ')
    )
    if mutating:
        with pathlib.Path(__file__).with_name('control.log').open('a') as log:
            log.write(request['type'] + '\n')
    print(json.dumps({'type':'response','id':request['id'],'command':request['type'],'success':True,'data':{}}), flush=True)
"#).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: String::new(),
        settings: Default::default(),
    }];
    let config: PiConfig = serde_json::from_value(json!({
        "execution":{"kind":"local"}, "os_home":root,
        "binary":"/usr/bin/python3", "node_binary":"/usr/bin/python3", "rpc_entry":helper,
    }))
    .unwrap();
    let client = pi::Client::spawn(config.clone()).unwrap();
    let mut projection = PiProjection::new(ConversationSummary {
        initiator: None,
        native_read_state: None,
        id: "pi:synthetic".into(),
        runtime_id: "pi".into(),
        title: crate::conversation::ConversationTitle::Untitled,
        cwd: Some(root.to_string_lossy().into_owned()),
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
    });
    projection.apply_event(&json!({"type":"agent_start"}));
    let snapshot = projection.snapshot.as_mut().unwrap();
    snapshot.messages = serde_json::from_value(json!([
        {"id":"u1","role":"user","completed":true,"blocks":[{"kind":"text","text":"first"}]},
        {"id":"a1","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"answer"}]},
        {"id":"u2","role":"user","completed":true,"blocks":[{"kind":"text","text":"running"}]}
    ]))
    .unwrap();
    let mut session = pi::PiSession::new(config);
    session.start(client, projection);
    core.session.install_execution(
        ActiveState::Pi(Box::new(session)),
        execution::SessionExecution::native(
            core.resolve_runtime_address("pi")
                .configured_instance()
                .unwrap()
                .clone(),
        ),
    );
    let source_key = core.session.key;
    let mut view = core.current_snapshot().unwrap();
    assert!(!view.actions.can_send);
    assert!(
        core.editable_messages(&view)
            .iter()
            .all(|edit| edit.in_place)
    );
    for access in [
        crate::conversation::InputAccess::ExternalController,
        crate::conversation::InputAccess::ExternalQueue,
        crate::conversation::InputAccess::ExternalExecution,
        crate::conversation::InputAccess::ReadOnly,
    ] {
        view.actions.input_access = access;
        let editable = core.editable_messages(&view);
        assert_eq!(editable.len(), 2);
        assert!(editable.iter().all(|edit| !edit.in_place));
    }
    view.conversation.parent_conversation_id = Some("parent".into());
    assert!(core.editable_messages(&view).is_empty());
    let mut target = core.runtime_instances[0].clone();
    target.id = "other-pi".into();
    target.enabled = false;
    core.runtime_instances.push(target);
    let current = core.current_snapshot().unwrap();
    let revision = core.edit_revision(&current).unwrap();
    let error = core
        .edit_message_for_test(
            "pi",
            "pi:synthetic",
            "u1",
            EditPlacement::InPlace,
            Some("other-pi"),
            Some(&revision),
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
        .unwrap_err();
    assert!(error.to_string().contains("已停用"));
    let missing = root.join("missing.txt").to_string_lossy().into_owned();
    let error = core
        .edit_message_for_test(
            "pi",
            "pi:synthetic",
            "u1",
            EditPlacement::InPlace,
            None,
            Some(&revision),
            None,
            crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "replacement".into(),
                attachments: vec![missing],
                effort: None,
                permission_mode: None,
            },
            None,
        )
        .unwrap_err();
    assert!(error.to_string().contains("无法读取附件"));
    let error = core
        .edit_message_for_test(
            "pi",
            "pi:synthetic",
            "u1",
            EditPlacement::Fork,
            None,
            Some(&revision),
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
        .unwrap_err();
    assert!(!matches!(error, RuntimeError::Busy(_)), "{error:?}");
    let fork_error = core.fork_message("pi", "pi:synthetic", "u1").unwrap_err();
    assert!(
        !matches!(fork_error, RuntimeError::Busy(_)),
        "{fork_error:?}"
    );
    assert!(core.turn_running());
    assert!(core.session.key == source_key);
    assert!(
        !root.join("control.log").exists(),
        "rejected edits sent runtime controls"
    );
    core.shutdown_active().unwrap();
    application.close_stopping_work().unwrap();
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn editing_choices_matches_deletion_source_across_pi_codex_and_linked_messages() {
    let root = std::env::temp_dir().join(format!(
        "velune-editing-choices-{}",
        crate::new_record_key()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![
        RuntimeInstance {
            enabled: true,
            id: "pi".into(),
            name: "Synthetic Pi".into(),
            type_id: RuntimeKind::Pi,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/pi".into()),
                ("nodeBinary".into(), "/synthetic/node".into()),
                ("agentDir".into(), root.join("pi").display().to_string()),
            ]),
        },
        RuntimeInstance {
            enabled: true,
            id: "codex".into(),
            name: "Synthetic Codex".into(),
            type_id: RuntimeKind::Codex166,
            gateway_id: "default".into(),
            settings: Default::default(),
        },
    ];

    let make_msg = |id: &str, role: &str| {
        serde_json::from_value::<Message>(serde_json::json!({
            "id": id,
            "role": role,
            "completed": true,
            "blocks": [{"kind": "text", "text": "hello"}]
        }))
        .unwrap()
    };
    let mut messages = vec![
        make_msg("pi:session:unique:0", "user"),
        make_msg("pi:session:unique-reply:0", "assistant"),
        make_msg("pi:session:shared:0", "user"),
        make_msg("pi:session:shared:1", "assistant"),
        make_msg("pi:session:nonzero:1", "user"),
    ];
    for index in 0..200 {
        messages.push(make_msg(&format!("pi:session:bulk-{index}:0"), "user"));
        messages.push(make_msg(
            &format!("pi:session:bulk-{index}-reply:0"),
            "assistant",
        ));
    }
    let mut snapshot: ConversationSnapshot = serde_json::from_value(serde_json::json!({
        "revision": 1,
        "conversation": {
            "id": "pi:conv",
            "runtimeId": "pi",
            "title": {"source": "untitled"},
            "canRename": false,
            "canDelete": false
        },
        "contextRuntimeId": "pi",
        "runState": "idle",
        "messages": messages,
        "transcriptItems": [],
        "transcriptOutline": [],
        "transcriptMessageIdentities": [],
        "actions": {"inputAccess": "editable", "canSend": true, "canCancel": false, "canSwitch": true}
    }))
    .unwrap();

    let choices = core.editable_messages(&snapshot);
    for choice in &choices {
        let expected = core.deletion_source(&snapshot, &choice.message_id);
        assert_eq!(choice.delete_only, expected.is_some());
        assert_eq!(
            choice.delete_following,
            expected.is_some_and(|(_, ids)| !ids.is_empty())
        );
    }
    assert!(choices[0].delete_only);
    assert!(!choices[1].delete_only);
    assert!(!choices[2].delete_only);

    for access in [
        crate::conversation::InputAccess::ExternalController,
        crate::conversation::InputAccess::ExternalQueue,
        crate::conversation::InputAccess::ExternalExecution,
    ] {
        snapshot.actions.input_access = access;
        let external = core.editable_messages(&snapshot);
        assert!(
            external
                .iter()
                .any(|edit| edit.message_id == choices[0].message_id)
        );
        assert!(
            external
                .iter()
                .all(|edit| !edit.in_place && !edit.delete_only && !edit.delete_following)
        );
        assert!(
            core.history_edit_plan(&snapshot, &choices[0].message_id, EditPlacement::Fork, None)
                .target()
                .is_ok()
        );
        assert!(
            core.history_edit_plan(
                &snapshot,
                &choices[0].message_id,
                EditPlacement::InPlace,
                None
            )
            .target()
            .is_err()
        );
        assert!(
            core.deletion_plan(&snapshot)
                .operation(&choices[0].message_id, false)
                .target()
                .is_err()
        );
    }
    snapshot.actions.input_access = crate::conversation::InputAccess::Editable;

    snapshot.conversation.id = "linked:conv".into();
    snapshot.conversation.runtime_id = "codex".into();
    snapshot.context_runtime_id = "codex".into();
    snapshot.messages = vec![
        make_msg("segment-0:orig-1", "user"),
        make_msg("segment-0:empty-origins", "user"),
        make_msg("segment-0:unmapped", "user"),
        make_msg("segment-1:tail-user", "user"),
    ];
    core.conversation_links = vec![crate::config::ConversationLink {
        id: "linked:conv".into(),
        segments: vec![
            crate::config::ConversationSegmentReference {
                runtime_instance_id: "pi".into(),
                runtime_type_id: RuntimeKind::Pi,
                native_conversation_id: "seg0".into(),
                cwd: None,
                cutoff: None,
                handoff: None,
                imported: None,
                excluded_message_ids: Vec::new(),
                message_origins: BTreeMap::new(),
                deleted: false,
            },
            crate::config::ConversationSegmentReference {
                runtime_instance_id: "codex".into(),
                runtime_type_id: RuntimeKind::Codex166,
                native_conversation_id: "seg1".into(),
                cwd: None,
                cutoff: None,
                handoff: None,
                imported: None,
                excluded_message_ids: Vec::new(),
                message_origins: BTreeMap::from([
                    ("segment-0:orig-1".into(), vec!["tail-a".into()]),
                    ("segment-0:empty-origins".into(), vec![]),
                ]),
                deleted: false,
            },
        ],
    }];
    let linked_choices = core.editable_messages(&snapshot);
    for choice in &linked_choices {
        let expected = core.deletion_source(&snapshot, &choice.message_id);
        assert_eq!(choice.delete_only, expected.is_some());
        assert_eq!(
            choice.delete_following,
            expected.is_some_and(|(_, ids)| !ids.is_empty())
        );
    }
    assert!(linked_choices[0].delete_only && linked_choices[0].delete_following);
    assert!(linked_choices[1].delete_only && !linked_choices[1].delete_following);
    assert!(!linked_choices[2].delete_only);
    assert!(linked_choices[3].delete_only && linked_choices[3].delete_following);

    // A gap prevents verification of the edited history. The UI and MCP
    // must agree even though the selected user message is still visible.
    snapshot
        .messages
        .push(make_msg("logical-history-gap:1", "system"));
    assert!(core.editable_messages(&snapshot).is_empty());
    assert!(
        core.mcp_editing_runtime(&snapshot, "segment-1:tail-user", EditPlacement::InPlace)
            .is_err()
    );

    // Cohub keeps its read-only historical editing path in all three entry points.
    core.conversation_links.clear();
    core.runtime_instances.push(RuntimeInstance {
        enabled: true,
        id: "cohub".into(),
        name: "Synthetic Cohub".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: String::new(),
        settings: Default::default(),
    });
    snapshot.conversation.id = "cohub:synthetic".into();
    snapshot.conversation.runtime_id = "cohub".into();
    snapshot.context_runtime_id = "cohub".into();
    snapshot.messages = vec![make_msg("input", "user")];
    core.present_history(snapshot, None);
    let view = core.current_snapshot().unwrap();
    assert!(view.follow_up.editable.is_empty());
    assert!(
        core.mcp_editing_runtime(&view, "input", EditPlacement::InPlace)
            .is_err()
    );
    let result = core.edit_message_for_test(
        "cohub",
        "cohub:synthetic",
        "input",
        EditPlacement::InPlace,
        None,
        None,
        None,
        crate::ComposedTurn {
            text: "replacement".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
            ignore_daily_limit: false,
        },
        None,
    );
    assert!(
        result.unwrap_err().to_string().contains("Cohub"),
        "Cohub edit must be refused"
    );

    application.close_stopping_work().unwrap();
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}
