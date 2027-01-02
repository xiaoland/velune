use super::*;

#[test]
fn edit_impact_counts_later_turns_instead_of_later_user_messages() {
    let messages = ["first", "steer-first", "second", "steer-second", "running"]
        .map(|id| json!({"id":id,"role":"user","blocks":[],"completed":true}));
    let mut snapshot: ConversationSnapshot = serde_json::from_value(json!({
        "revision": 1,
        "conversation": {"id":"source","runtimeId":"pi","title":{"source":"untitled"},"canRename":false,"canDelete":false},
        "contextRuntimeId": "pi",
        "runState": "running",
        "messages": messages,
        "transcriptItems": [],
        "transcriptOutline": [],
        "transcriptMessageIdentities": [],
        "actions": {"canSend":false,"canCancel":true,"canSwitch":true}
    })).unwrap();
    snapshot.transcript_turns = ["first", "second", "running"]
        .into_iter()
        .map(|id| crate::conversation::TranscriptTurn {
            id: format!("work:{id}"),
            user_message_id: id.into(),
            segments: vec![velune_conversation::TranscriptSegment {
                is_running: false,
                shows_turn_details: true,
                id: "segment".into(),
                work_message_ids: vec![format!("steer-{id}")],
                work_steps: Vec::new(),
                work_status: Vec::new(),
                live: None,
                reply: None,
            }],
            duration_ms: None,
            is_running: id == "running",
            can_fork: false,
            outcome: None,
            settings: None,
            usage: None,
        })
        .collect();
    let turns = following_edit_turns(&snapshot);
    assert_eq!(turns["first"], 2);
    assert_eq!(turns["steer-first"], 2);
    assert_eq!(turns["second"], 1);
    assert_eq!(turns["steer-second"], 1);
    assert_eq!(turns["running"], 0);
}

#[test]
fn claude_fork_resolves_the_selected_native_message_across_projection_drift() {
    fn view(inputs: &[(&str, &str)]) -> ConversationSnapshot {
        let messages: Vec<_> = inputs
            .iter()
            .map(|(id, text)| {
                json!({"id":id,"role":"user","completed":true,
                    "blocks":[{"kind":"text","text":text}]})
            })
            .collect();
        serde_json::from_value(json!({
                "revision":1,"conversation":{"id":"claude:source","runtimeId":"claude","title":{"source":"untitled"},"canRename":false,"canDelete":false},
                "contextRuntimeId":"claude","runState":"idle","messages":messages,
                "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
                "actions":{"inputAccess":"editable","canSend":true,"canCancel":false,"canSwitch":true}
            })).unwrap()
    }

    let mut current = view(&[("older", "first"), ("selected", "same text")]);
    let cold = view(&[
        ("older", "first"),
        ("lookalike", "same text"),
        ("selected", "same text"),
    ]);
    let users: Vec<_> = cold.messages.iter().collect();
    let resolve = |current: &ConversationSnapshot, users: &[&Message]| {
        claude_fork_user_index(current, users, 1, &current.messages[1])
    };
    assert_eq!(resolve(&current, &users), Some(2));
    assert_eq!(resolve(&current, &users[..2]), None);

    current.messages[1].id = "9:11:user".into();
    assert_eq!(resolve(&current, &[users[0], users[2]]), Some(1));
    assert_eq!(resolve(&current, &users), None);
    assert_eq!(resolve(&current, &users[1..]), None);

    current
        .message_identity_confirmations
        .push(crate::conversation::MessageIdentityConfirmation {
            previous_id: "9:11:user".into(),
            current_id: "selected".into(),
        });
    assert_eq!(resolve(&current, &users), Some(2));
}

#[test]
fn linked_edit_accepts_legacy_error_prefix_but_rejects_changed_source_content() {
    let root = std::env::temp_dir().join(format!("velune-prefix-edit-{}", crate::new_record_key()));
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = ["source", "tail"]
        .into_iter()
        .map(|id| RuntimeInstance {
            enabled: true,
            id: id.into(),
            name: id.into(),
            type_id: RuntimeKind::Acp,
            gateway_id: String::new(),
            settings: Default::default(),
        })
        .collect();
    let snapshot = |runtime: &str, id: &str, messages: serde_json::Value| -> ConversationSnapshot {
        serde_json::from_value(json!({
                "revision":1,"conversation":{"id":id,"runtimeId":runtime,"title":{"source":"native","text":"Synthetic"},"cwd":"/synthetic","canRename":false,"canDelete":false},
                "contextRuntimeId":runtime,"runState":"idle","messages":messages,
                "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
                "actions":{"inputAccess":"editable","canSend":true,"canCancel":false,"canSwitch":true}
            })).unwrap()
    };
    let source = snapshot(
        "source",
        "source:native",
        json!([
            {"id":"source-user","role":"user","completed":true,"blocks":[{"kind":"text","text":"original source"}]},
            {"id":"source-error","role":"system","completed":true,"blocks":[{"kind":"runtimeFailure","failure":"other","detail":"API Error\nClaude Code 错误类型：overloaded_error","retry":null}]}
        ]),
    );
    let mut legacy = source.messages.clone();
    legacy[1].blocks = vec![
        MessageBlock::Notice {
            text: "API Error".into(),
        },
        MessageBlock::Notice {
            text: "Claude Code 错误类型：overloaded_error".into(),
        },
    ];
    let stored = super::super::super::continuation::prefix_digest(&legacy).unwrap();
    let tail = snapshot(
        "tail",
        "tail:native",
        json!([
            {"id":"tail-user","role":"user","completed":true,"blocks":[{"kind":"text","text":"edit this"}]}
        ]),
    );
    let link: crate::config::ConversationLink = serde_json::from_value(json!({
            "id":"source:logical","segments":[
                {"runtimeInstanceId":"source","runtimeTypeId":RuntimeKind::Acp,"nativeConversationId":"source:native","cwd":"/synthetic","cutoff":{"messageCount":2,"prefixDigest":stored},"handoff":null,"imported":null,"deleted":false},
                {"runtimeInstanceId":"tail","runtimeTypeId":RuntimeKind::Acp,"nativeConversationId":"tail:native","cwd":"/synthetic","cutoff":null,"handoff":null,"imported":null,"deleted":false}
            ]
        })).unwrap();
    core.conversation_links.push(link.clone());
    let (tail, mut projection) = core
        .read_link_with(&link, |segment| {
            Ok(if segment.runtime_instance_id == "source" {
                source.clone().into()
            } else {
                tail.clone().into()
            })
        })
        .unwrap();
    projection
        .sealed_sources
        .insert(source.conversation.id.clone(), source.clone());
    core.session.active_state = ActiveState::History(Box::new(tail));
    core.session.logical_projection = Some(projection);
    let current = core.current_snapshot().unwrap();
    assert!(
        core.read_edit_sources(&current, None).is_ok(),
        "a display upgrade must not block a linked edit"
    );
    let cached = core
        .session
        .logical_projection
        .as_mut()
        .unwrap()
        .sealed_sources
        .get_mut("source:native")
        .unwrap();
    cached.messages[0].blocks = vec![MessageBlock::Text {
        text: "changed source".into(),
    }];
    assert!(
        core.read_edit_sources(&current, None)
            .unwrap_err()
            .to_string()
            .contains("会话来源已改变")
    );
    app.close_stopping_work().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn linked_fork_respects_the_checked_native_segment_boundary() {
    use crate::config::{ConversationCutoff, ConversationLink};
    use std::io::Write as _;
    use velune_agent_runtime::import::Block;

    const SOURCE: &str = "22f06040-64f4-4337-aa3d-92003f66d522";
    const TAIL: &str = "92d7c668-03a3-49c2-a190-00365e9c49bb";
    let root = velune_test_support::TempRoot::new("sealed-fork");
    let project = root.dir("native/projects/synthetic");
    let file = |session: &str| project.join(format!("{session}.jsonl"));
    let record = |session: &str, role: &str, id: &str, parent: Option<&str>, text: &str| {
        json!({
            "type": role, "uuid": id, "parentUuid": parent,
            "sessionId": session, "cwd": root.path(),
            "message": {"role": role, "id": id, "stop_reason": "end_turn", "content": text}
        })
    };
    let mut source = std::fs::File::create(file(SOURCE)).unwrap();
    for entry in [
        record(SOURCE, "user", "u1", None, "first prompt"),
        record(SOURCE, "assistant", "a1", Some("u1"), "first answer"),
        record(SOURCE, "user", "u2", Some("a1"), "last sealed prompt"),
        record(SOURCE, "assistant", "a2", Some("u2"), "last sealed answer"),
    ] {
        writeln!(source, "{entry}").unwrap();
    }
    let mut tail = std::fs::File::create(file(TAIL)).unwrap();
    for entry in [
        record(TAIL, "user", "u3", None, "active prompt"),
        record(TAIL, "assistant", "a3", Some("u3"), "active answer"),
    ] {
        writeln!(tail, "{entry}").unwrap();
    }
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.join("app"),
        resources_directory: root.path().to_owned(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = ["source", "tail"]
        .into_iter()
        .map(|id| RuntimeInstance {
            enabled: true,
            id: id.into(),
            name: id.into(),
            type_id: RuntimeKind::ClaudeCode,
            gateway_id: String::new(),
            settings: serde_json::from_value(json!({
                "binary": root.join("unused"),
                "agentDir": root.join("native"),
            }))
            .unwrap(),
        })
        .collect();
    let source_id = format!("source:{SOURCE}");
    let original = core.read_history("source", &source_id).unwrap();
    let mut sealed = core.segment_reference(&original).unwrap();
    sealed.cutoff = Some(ConversationCutoff {
        message_count: original.messages.len() as u64,
        prefix_digest: super::super::super::continuation::prefix_digest(&original.messages)
            .unwrap(),
    });
    writeln!(
        source,
        "{}",
        record(SOURCE, "user", "u4", Some("a2"), "later external prompt")
    )
    .unwrap();
    writeln!(
        source,
        "{}",
        record(
            SOURCE,
            "assistant",
            "a4",
            Some("u4"),
            "later external answer"
        )
    )
    .unwrap();
    let source_bytes = std::fs::read(file(SOURCE)).unwrap();
    let context_text = |context: &velune_agent_runtime::import::Context| {
        context
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                Block::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let old_full_export = velune_agent_runtime::history::export_context(
        &core
            .history_config(
                core.resolve_runtime_address("source")
                    .configured_instance()
                    .unwrap(),
            )
            .unwrap(),
        SOURCE,
    )
    .unwrap();
    assert!(context_text(&old_full_export).contains(&"later external prompt".to_owned()));

    for tail_runtime in ["tail", "source"] {
        let tail = core
            .read_history(tail_runtime, &format!("{tail_runtime}:{TAIL}"))
            .unwrap();
        let link = ConversationLink {
            id: source_id.clone(),
            segments: vec![sealed.clone(), core.segment_reference(&tail).unwrap()],
        };
        core.conversation_links = vec![link.clone()];
        let (tail, view) = core.read_link(&link).unwrap();
        core.present_history(tail, Some(view));
        let current = core.current_snapshot().unwrap();
        assert_eq!(
            context_text(
                &branch_context(core, &current, "segment-0:u1", HistoryOperation::Fork)
                    .unwrap()
                    .context
            ),
            ["first prompt", "first answer"]
        );
        assert_eq!(
            context_text(
                &branch_context(
                    core,
                    &current,
                    "segment-0:u2",
                    HistoryOperation::Edit(EditPlacement::Fork)
                )
                .unwrap()
                .context
            ),
            ["first prompt", "first answer"]
        );
        assert_eq!(
            context_text(
                &branch_context(core, &current, "segment-1:u3", HistoryOperation::Fork)
                    .unwrap()
                    .context
            ),
            ["active prompt", "active answer"]
        );
        let through_seal =
            branch_context(core, &current, "segment-0:u2", HistoryOperation::Fork).unwrap();
        assert_eq!(
            context_text(&through_seal.context),
            [
                "first prompt",
                "first answer",
                "last sealed prompt",
                "last sealed answer"
            ]
        );
        // A hidden event after the sealed visible prefix would have the same
        // digest. Do not promote it to a verified boundary.
        let mut uncertain = current.clone();
        let last = uncertain
            .executions
            .records
            .iter_mut()
            .find(|r| r.message_ids.iter().any(|id| id == "segment-0:u2"))
            .unwrap();
        last.replay_through = Some("hidden".into());
        let failure = crate::Failure::from(
            branch_context(core, &uncertain, "segment-0:u2", HistoryOperation::Fork)
                .err()
                .expect("hidden endpoint"),
        );
        assert_eq!(failure.code, "fork_sealed_boundary_unavailable");
        assert_eq!(core.current_snapshot().unwrap().conversation.id, source_id);
        assert_eq!(core.conversation_links, [link]);
        assert_eq!(std::fs::read(file(SOURCE)).unwrap(), source_bytes);
        assert_eq!(std::fs::read_dir(&project).unwrap().count(), 2);
    }

    let changed = String::from_utf8(source_bytes)
        .unwrap()
        .replace("first answer", "changed answer");
    std::fs::write(file(SOURCE), changed).unwrap();
    let current = core.current_snapshot().unwrap();
    let error = branch_context(core, &current, "segment-0:u1", HistoryOperation::Fork)
        .err()
        .expect("changed sealed prefix must be rejected");
    assert!(error.to_string().contains("会话来源已改变"));
    app.close_stopping_work().unwrap();
}

#[test]
fn edit_revision_survives_finished_activity_projection_reload() {
    let root =
        std::env::temp_dir().join(format!("velune-edit-settled-{}", crate::new_record_key()));
    std::fs::create_dir_all(&root).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let mut view: ConversationSnapshot = serde_json::from_value(json!({
            "revision":1,
            "conversation":{"id":"pi:settled","runtimeId":"pi","title":{"source":"native","text":"Synthetic"},"canRename":false,"canDelete":false},
            "contextRuntimeId":"pi","runState":"idle",
            "messages":[
                {"id":"u1","role":"user","completed":true,"blocks":[{"kind":"text","text":"first"}]},
                {"id":"a1","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"reply"}]},
                {"id":"u2","role":"user","completed":true,"blocks":[{"kind":"text","text":"second"}]},
                {"id":"a2","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"last reply"}]}
            ],
            "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
            "actions":{"inputAccess":"editable","canSend":true,"canCancel":false,"canSwitch":true}
        })).unwrap();
    view.executions
        .begin(crate::conversation::ExecutionKind::UserTurn, false);
    view.executions.attach("u2");
    view.executions.attach("a2");
    view.executions
        .finish(Some(crate::conversation::TurnOutcome::Completed));
    app.runtime.session.active_state = ActiveState::History(Box::new(view.clone().into()));
    let before = app.runtime.edit_revision(&view).unwrap();
    let mut cold = view.clone();
    cold.executions.current = None;
    assert_eq!(
        before,
        app.runtime.edit_revision(&cold).unwrap(),
        "a finished activity is not a history mutation"
    );
    app.runtime
        .check_edit_revision(&cold, Some(&before))
        .unwrap();
    let mut resumed = cold.clone();
    let mut reply = cold.messages[3].clone();
    reply.id = "resumed-reply".into();
    resumed.messages.push(reply);
    assert!(
        app.runtime
            .check_edit_revision(&resumed, Some(&before))
            .is_ok()
    );
    assert!(app.runtime.check_edit_revision(&cold, Some(":")).is_err());
    let mut changed = cold.clone();
    changed.messages[3].blocks = vec![MessageBlock::Text {
        text: "new native content".into(),
    }];
    assert!(
        app.runtime
            .check_edit_revision(&changed, Some(&before))
            .is_ok()
    );
    cold.executions
        .begin(crate::conversation::ExecutionKind::UserTurn, false);
    cold.run_state = crate::conversation::RunState::Running;
    assert!(
        app.runtime
            .check_edit_revision(&cold, Some(&before))
            .is_ok(),
        "activity alone does not change the user history"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deletion_links_keep_new_schema_and_refuse_unknown_or_corrupt_state() {
    let root =
        std::env::temp_dir().join(format!("velune-delete-schema-{}", crate::new_record_key()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("conversation-links.json");
    std::fs::write(&path, br#"{"schemaVersion":2,"links":[]}"#).unwrap();
    let application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let repository = &application.runtime.repository;
    repository.store_conversation_links(&[]).unwrap();
    let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["schemaVersion"], 3);
    let current = json!({"schemaVersion":3,"links":[{"id":"logical","segments":[{
        "runtimeInstanceId":"pi","runtimeTypeId":RuntimeKind::Pi,
        "nativeConversationId":"pi:native","cwd":null,"cutoff":null,"handoff":null,"deleted":false
    }]}]});
    let mut envelope = current.clone();
    envelope["future"] = true.into();
    let mut nested = current.clone();
    nested["links"][0]["segments"][0]["future"] = true.into();
    std::fs::write(&path, serde_json::to_vec(&current).unwrap()).unwrap();
    let links = repository.load_conversation_links().unwrap();
    repository.store_conversation_links(&links).unwrap();
    for (bytes, diagnostic) in [
        (
            br#"{"schemaVersion":99,"links":[]}"#.to_vec(),
            "当前版本的 Velune 无法读取会话关联记录的格式",
        ),
        (
            br#"{"schemaVersion":2,"links":[]}"#.to_vec(),
            "需要先重新打开应用完成可恢复迁移",
        ),
        (
            serde_json::to_vec(&envelope).unwrap(),
            "含当前版本无法识别的字段",
        ),
        (
            serde_json::to_vec(&nested).unwrap(),
            "unknown field `future`",
        ),
        (b"{corrupt".to_vec(), "key must be a string"),
    ] {
        std::fs::write(&path, &bytes).unwrap();
        let error = repository.store_conversation_links(&links).unwrap_err();
        assert!(
            error.to_string().contains(diagnostic),
            "{diagnostic}: {error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}

fn branch_context(
    core: &CoreRuntime,
    current: &ConversationSnapshot,
    id: &str,
    operation: HistoryOperation,
) -> Result<planning::BranchExport, RuntimeError> {
    use translation::{TranslatedEdit, TranslationAction};
    let target = &current.context_runtime_id;
    let action = match operation {
        HistoryOperation::Fork => TranslationAction::Fork { selection: None },
        HistoryOperation::Edit(_) => {
            let turn = crate::ComposedTurn {
                text: "replacement".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
                ignore_daily_limit: false,
            };
            let options =
                core.resolve_turn_request(target, &current.conversation.id, None, &turn)?;
            TranslationAction::Edit(Box::new(TranslatedEdit {
                options,
                turn,
                staged: None,
            }))
        }
        _ => unreachable!(),
    };
    core.prepare_translation(current.clone(), id, target, action)?
        .export_context_for_test()
}
