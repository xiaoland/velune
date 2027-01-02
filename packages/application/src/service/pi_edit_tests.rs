use super::*;
use std::{fs, path::PathBuf};
use velune_conversation::{EditPlacement, MessageRole, RunState, RuntimeInteractionReply};
use velune_test_support::{TempRoot, pi_fixture_header, write_pi_fixture};

mod delivery;
mod dependencies;
mod fallback;
mod mcp;
mod remaining_intents;

struct Fixture(TempRoot);

impl Fixture {
    fn new(gate: &str, reject: bool) -> Self {
        let root = TempRoot::new("pi-edit-async");
        write_pi_fixture(&root, gate, reject);
        Self(root)
    }
    fn options(&self) -> Options {
        Options {
            home_directory: self.0.join("app"),
            resources_directory: self.0.to_path_buf(),
        }
    }
    fn upsert_command(&self) -> Command {
        Command::UpsertRuntime {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "pi".into(),
                name: "Synthetic Pi".into(),
                type_id: crate::conversation::RuntimeKind::Pi,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        self.0.join("pi").to_string_lossy().into_owned(),
                    ),
                    (
                        "nodeBinary".into(),
                        self.0.join("node").to_string_lossy().into_owned(),
                    ),
                    ("agentDir".into(), self.0.to_string_lossy().into_owned()),
                    ("sessionDir".into(), self.0.to_string_lossy().into_owned()),
                ]),
            },
        }
    }
    fn open(&self) -> ApplicationService {
        let service = ApplicationService::open(self.options()).unwrap();
        service
            .execute(ClientViewId("edit".into()), self.upsert_command())
            .unwrap();
        service
    }
    fn id(&self, name: &str) -> String {
        format!("pi:{}", self.0.join(format!("{name}.jsonl")).display())
    }
    fn wait(&self, name: &str) {
        let end = Instant::now() + Duration::from_secs(6);
        while !self.0.join(name).exists() {
            assert!(Instant::now() < end, "helper did not enter {name}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn requests(&self, name: &str) -> Vec<serde_json::Value> {
        fs::read_to_string(self.0.join(format!("{name}-wire")))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for marker in [
            "release",
            "release-fork",
            "release-model",
            "release-preflight",
            "release-native-end",
            "release-primary-clear",
            "release-primary-abort",
            "release-primary-fact",
            "release-composed-send",
            "release-compact",
            "release-delete",
        ] {
            let _ = fs::write(self.0.join(marker), []);
        }
        let _ = fs::remove_file(self.0.join("hold-index"));
    }
}
fn close_after_cleanup(service: &ApplicationService) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match service.close(true) {
            Ok(()) => return,
            Err(error) if error.code == "busy" && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("service cleanup did not finish: {error}"),
        }
    }
}

fn later(
    service: &ApplicationService,
    view: &str,
    command: Command,
) -> mpsc::Receiver<Result<Response, Failure>> {
    let (reply, result) = mpsc::channel();
    let service = service.clone();
    let view = ClientViewId(view.into());
    std::thread::spawn(move || {
        let _ = reply.send(service.execute(view, command));
    });
    result
}
fn snapshot(service: &ApplicationService, id: String) -> crate::DeliveredSnapshot {
    let Response::ReadSnapshot(result) = service
        .execute(
            ClientViewId("observer".into()),
            Command::ReadSnapshot {
                runtime_id: "pi".into(),
                conversation_id: id,
            },
        )
        .unwrap()
    else {
        panic!("snapshot response")
    };
    result.snapshot.unwrap()
}

#[test]
fn trajectory_owner_dispatch_preserves_active_session_and_client_view() {
    let fixture = Fixture::new("trajectory", false);
    let mut application = Application::open(fixture.options()).unwrap();
    let view = ClientViewId("active-view".into());
    application
        .execute_command(fixture.upsert_command(), false, &view)
        .unwrap();
    let parked = fixture.id("edit");
    let active = fixture.id("other");
    for id in [&parked, &active] {
        application
            .runtime
            .serve(
                crate::local::Focus::Conversation(id.clone()),
                crate::local::Login::Allows,
                |core| core.open_conversation("pi", id),
            )
            .unwrap();
    }
    let mut owner = Owner::new(
        application,
        mpsc::channel().0,
        Default::default(),
        HistoryWorkers::start().unwrap(),
        CatalogWorker::start().unwrap(),
    );
    owner.touch_client_view(&ClientView::Isolated(view.clone()));
    let clock = owner.sequence;
    let revision = owner.revision;
    let command = Command::ExportConversationTrajectory {
        runtime_id: "pi".into(),
        conversation_id: parked,
        options: serde_json::from_value(serde_json::json!({})).unwrap(),
    };
    assert!(!command.traits().touch_view);
    let reply = owner.execute(view.clone(), None, command).unwrap();
    let Response::ExportConversationTrajectory(export) = reply.response else {
        panic!("trajectory response");
    };
    assert!(export.json.contains("old selected body"));
    assert_eq!(reply.revision, revision);
    assert_eq!(owner.sequence, clock);
    assert_eq!(owner.views.last_used(&view), Some(clock));
    let snapshot = owner
        .application
        .runtime
        .snapshot("pi", &active)
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(snapshot.conversation.id, active);
}

#[test]
fn pi_compaction_live_rename_does_not_read_the_native_index() {
    let fixture = Fixture::new("compact-recovery", false);
    let service = fixture.open();
    let id = fixture.id("edit");
    let initial = snapshot(&service, id.clone());
    assert!(initial.follow_up.can_compact);
    service
        .execute(
            ClientViewId("edit".into()),
            Command::CompactConversation {
                runtime_id: "pi".into(),
                conversation_id: id.clone(),
                selection: None,
            },
        )
        .unwrap();
    fixture.wait("entered-compact");
    fs::write(fixture.0.join("hold-index"), []).unwrap();
    let rename = later(
        &service,
        "edit",
        Command::RenameConversation {
            runtime_id: "pi".into(),
            conversation_id: id.clone(),
            title: "Updated during compaction".into(),
        },
    )
    .recv_timeout(Duration::from_secs(2));
    fs::remove_file(fixture.0.join("hold-index")).unwrap();
    let Response::RenameConversation(configuration) = rename
        .expect("live rename must not wait for the session index")
        .unwrap()
    else {
        panic!("rename response")
    };
    assert!(!fixture.0.join("entered-index").exists());
    assert!(
        configuration
            .listing
            .into_snapshot()
            .unwrap()
            .conversations
            .iter()
            .any(|row| {
                row.conversation.id == id
                    && row.conversation.title.display_text() == "Updated during compaction"
            })
    );
    fixture.wait("name-written");
    fs::write(fixture.0.join("release-compact"), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = snapshot(&service, id.clone());
        if current.actions.can_send {
            assert_eq!(
                current.conversation.title.display_text(),
                "Updated during compaction"
            );
            assert_eq!(current.run_state, RunState::Idle);
            break;
        }
        assert!(Instant::now() < deadline, "Pi compaction did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    close_after_cleanup(&service);
}

#[test]
fn pi_compaction_disconnect_preserves_failure_and_allows_a_new_turn() {
    let fixture = Fixture::new("compact-disconnect", false);
    let service = fixture.open();
    let id = fixture.id("edit");
    let initial = snapshot(&service, id.clone());
    assert!(initial.follow_up.can_compact);
    service
        .execute(
            ClientViewId("edit".into()),
            Command::CompactConversation {
                runtime_id: "pi".into(),
                conversation_id: id.clone(),
                selection: None,
            },
        )
        .unwrap();
    fixture.wait("entered-compact");
    fs::write(fixture.0.join("release-compact"), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = snapshot(&service, id.clone());
        if current.run_state == RunState::Failed && current.actions.can_send {
            assert_eq!(
                current.actions.input_access,
                velune_conversation::InputAccess::Editable
            );
            assert!(
                current
                    .messages
                    .iter()
                    .any(|message| message.blocks.iter().any(|block| {
                        matches!(block, crate::DeliveredBlock::ContextCompaction { text }
                    if text.contains("上下文压缩已中断"))
                    }))
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "session remained unwritable after compact transport failure"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    service
        .execute(
            ClientViewId("edit".into()),
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "pi".into(),
                conversation_id: id,
                target_runtime_id: "pi".into(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "Explicit follow-up after failed compact".into(),
                    attachments: vec![],
                    effort: None,
                    permission_mode: None,
                },
            },
        )
        .unwrap();
    assert_eq!(
        fixture
            .requests("edit")
            .iter()
            .filter(|request| request["message"] == "Explicit follow-up after failed compact")
            .count(),
        1
    );
    close_after_cleanup(&service);
}

fn start_edit(
    service: &ApplicationService,
    fixture: &Fixture,
    text: String,
) -> mpsc::Receiver<Result<Response, Failure>> {
    let current = snapshot(service, fixture.id("edit"));
    let editable = current
        .follow_up
        .editable
        .iter()
        .find(|item| item.message_id.ends_with("edited-user:0"))
        .unwrap();
    later(
        service,
        "edit",
        Command::EditMessage {
            submission_id: None,
            runtime_id: "pi".into(),
            conversation_id: fixture.id("edit"),
            message_id: editable.message_id.clone(),
            placement: EditPlacement::InPlace,
            target_runtime_id: None,
            expected_revision: editable.revision.clone(),
            selection: Some(crate::ModelSelection::Native {
                provider_id: Some("synthetic".into()),
                model_id: "alpha".into(),
            }),
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text,
                attachments: vec![],
                effort: None,
                permission_mode: None,
            },
        },
    )
}
fn assert_no_successors(fixture: &Fixture, phase: &str) {
    let wire = fixture.requests("edit");
    assert!(
        !wire
            .iter()
            .any(|r| r["type"] == "prompt"
                && r["message"].as_str().is_some_and(|s| !s.starts_with('/'))),
        "replacement dispatched before {phase} confirmation"
    );
    if matches!(phase, "branch" | "snapshot") {
        assert!(!wire.iter().any(|r| r["type"] == "set_model"));
    }
}
fn other_session_progress(service: &ApplicationService, fixture: &Fixture) {
    let other = snapshot(service, fixture.id("other"));
    let interaction = other
        .pending_interactions
        .first()
        .expect("other session question");
    let velune_conversation::InteractionKind::UserInput { questions } = &interaction.kind else {
        panic!("Pi confirm must project a question, not an approval decision");
    };
    assert_eq!(questions.len(), 1);
    let question = &questions[0];
    let option = question
        .options
        .iter()
        .find(|option| option.id == "yes")
        .expect("native confirm affirmative option");
    let replies = || {
        fixture
            .requests("other")
            .into_iter()
            .filter(|request| request["type"] == "extension_ui_response")
            .collect::<Vec<_>>()
    };
    assert!(replies().is_empty());
    let rejected = later(
        service,
        "other",
        Command::ReplyRuntimeInteraction {
            runtime_id: "pi".into(),
            conversation_id: fixture.id("other"),
            interaction_id: interaction.id.clone(),
            reply: RuntimeInteractionReply::Decision {
                option_id: option.id.clone(),
            },
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .err()
    .expect("decision is not a Pi question answer");
    assert_eq!(rejected.class(), FailureClass::Defect);
    assert_eq!(rejected.code, "invalid");
    assert!(
        replies().is_empty(),
        "local validation rejection dispatched native reply wire"
    );
    assert!(
        snapshot(service, fixture.id("other"))
            .pending_interactions
            .iter()
            .any(|pending| pending.id == interaction.id),
        "local rejection consumed the pending question"
    );
    later(
        service,
        "other",
        Command::ReplyRuntimeInteraction {
            runtime_id: "pi".into(),
            conversation_id: fixture.id("other"),
            interaction_id: interaction.id.clone(),
            reply: RuntimeInteractionReply::Answers {
                answers: vec![velune_conversation::InteractionAnswer {
                    question_id: question.id.clone(),
                    values: vec![option.id.clone()],
                }],
            },
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .unwrap();
    fixture.wait("other-replied");
    let native = replies();
    assert_eq!(
        native.len(),
        1,
        "correcting local validation must send exactly one native answer"
    );
    assert_eq!(native[0]["id"], interaction.id);
    assert_eq!(native[0]["confirmed"], true);
    later(
        service,
        "other",
        Command::Cancel {
            runtime_id: "pi".into(),
            conversation_id: fixture.id("other"),
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .unwrap();
    fixture.wait("other-cancelled");
}
fn prepare_other(service: &ApplicationService, fixture: &Fixture) {
    snapshot(service, fixture.id("other"));
    later(
        service,
        "other",
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "pi".into(),
            conversation_id: fixture.id("other"),
            target_runtime_id: "pi".into(),
            selection: None,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "synthetic other input".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
            },
        },
    )
    .recv_timeout(Duration::from_secs(4))
    .expect("synthetic other session must acknowledge the accepted prompt")
    .unwrap();
    let end = Instant::now() + Duration::from_secs(4);
    while snapshot(service, fixture.id("other"))
        .pending_interactions
        .is_empty()
    {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn pi_same_session_reply_and_cancel_keep_edit_fact_channel_and_late_acceptance() {
    let fixture = Fixture::new("primary-controls", false);
    let service = fixture.open();
    service
        .execute(
            ClientViewId("configuration".into()),
            Command::UpsertRuntimeWithExecution {
                runtime: crate::config::RuntimeInstance {
                    enabled: true,
                    id: "pi".into(),
                    name: "Synthetic Pi".into(),
                    type_id: crate::conversation::RuntimeKind::Pi,
                    gateway_id: "default".into(),
                    settings: BTreeMap::from([
                        (
                            "binary".into(),
                            fixture.0.join("pi").to_string_lossy().into_owned(),
                        ),
                        (
                            "nodeBinary".into(),
                            fixture.0.join("node").to_string_lossy().into_owned(),
                        ),
                        ("agentDir".into(), fixture.0.to_string_lossy().into_owned()),
                        (
                            "sessionDir".into(),
                            fixture.0.to_string_lossy().into_owned(),
                        ),
                    ]),
                },
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Managed { remote_root: None },
                    ..Default::default()
                },
            },
        )
        .unwrap();
    let edit = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("primary-prompt-read");
    let end = Instant::now() + Duration::from_secs(3);
    let question = loop {
        let view = snapshot(&service, fixture.id("edit"));
        if let Some(interaction) = view.pending_interactions.first() {
            break interaction.clone();
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    };
    let velune_conversation::InteractionKind::UserInput { questions } = &question.kind else {
        panic!("native form question")
    };
    let answer = questions.first().unwrap();
    let yes = answer
        .options
        .iter()
        .find(|option| option.id == "yes")
        .unwrap();
    later(
        &service,
        "edit",
        Command::ReplyRuntimeInteraction {
            runtime_id: "pi".into(),
            conversation_id: fixture.id("edit"),
            interaction_id: question.id.clone(),
            reply: RuntimeInteractionReply::Answers {
                answers: vec![velune_conversation::InteractionAnswer {
                    question_id: answer.id.clone(),
                    values: vec![yes.id.clone()],
                }],
            },
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .unwrap();
    fixture.wait("primary-answered");
    assert!(
        matches!(edit.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "answer consumed the original edit wait"
    );
    let replies = fixture.requests("edit");
    assert_eq!(
        replies
            .iter()
            .filter(|r| r["type"] == "extension_ui_response")
            .count(),
        1
    );
    let cancel = later(
        &service,
        "edit",
        Command::Cancel {
            runtime_id: "pi".into(),
            conversation_id: fixture.id("edit"),
        },
    );
    fixture.wait("primary-clear-read");
    snapshot(&service, fixture.id("edit"));
    assert!(
        fixture
            .requests("edit")
            .iter()
            .all(|r| r["type"] != "abort")
    );
    assert!(matches!(cancel.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert!(matches!(edit.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-primary-clear"), []).unwrap();
    fixture.wait("primary-abort-read");
    assert!(
        matches!(cancel.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "ClearQueue ACK fabricated Abort acceptance"
    );
    assert!(matches!(edit.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-primary-abort"), []).unwrap();
    assert!(matches!(
        cancel
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap(),
        Response::Cancel(_)
    ));
    assert!(
        matches!(edit.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "Cancel discarded the pending prompt fact channel"
    );
    assert_ne!(
        snapshot(&service, fixture.id("edit")).run_state,
        RunState::Running
    );
    fs::write(fixture.0.join("release-primary-fact"), []).unwrap();
    let Response::EditMessage(result) = edit.recv_timeout(Duration::from_secs(3)).unwrap().unwrap()
    else {
        panic!("late exact prompt fact")
    };
    assert_eq!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Sending)
    );
    assert_ne!(
        result.snapshot.unwrap().run_state,
        RunState::Running,
        "late preflight ACK restarted a cancelled native turn"
    );
    let wire = fixture.requests("edit");
    assert_eq!(
        wire.iter()
            .filter(|r| r["message"] == "replacement")
            .count(),
        1
    );
    assert_eq!(
        wire.iter().filter(|r| r["type"] == "clear_queue").count(),
        1
    );
    assert_eq!(wire.iter().filter(|r| r["type"] == "abort").count(), 1);
    assert_eq!(
        wire.iter()
            .filter(|r| r["type"] == "extension_ui_response")
            .count(),
        1
    );
    close_after_cleanup(&service);
}

#[test]
fn managed_history_no_choice_pi_send_and_edit_use_the_same_wire_settings() {
    let mut delivered = Vec::new();
    for placement in [
        None,
        Some(EditPlacement::InPlace),
        Some(EditPlacement::Fork),
    ] {
        let fixture = Fixture::new("managed-history-test", false);
        let mut history: serde_json::Value =
            serde_json::from_slice(&fs::read(fixture.0.join("edit-history.json")).unwrap())
                .unwrap();
        let service = fixture.open();
        let execute = |command| service.execute(ClientViewId("edit".into()), command);
        let Response::SaveProvider(saved) = execute(Command::SaveProvider {
            gateway_id: "default".into(),
            provider: crate::ProviderDraft {
                id: "only".into(),
                name: "Synthetic".into(),
                protocol: crate::config::Protocol::Responses,
                endpoint: "http://127.0.0.1:9/v1".into(),
                execution_backend: crate::config::ExecutionBackend::Http,
                request_profile: crate::config::RequestProfile::Native,
                codex_client_version: None,
                authentication_source: crate::ProviderAuthenticationSource::ApiKey,
                quota_source: crate::config::ProviderQuotaSource::None,
                budget: None,
                quota_limits: vec![],
                models: vec![velune_application_api::ProviderModel {
                    record_key: String::new(),
                    provider_model_id: "shared-model-name".into(),
                    nickname: "Synthetic".into(),
                    icon: None,
                    context_window: None,
                    max_output_tokens: None,
                    reasoning_levels: Some(vec!["high".into()]),
                    request_parameters: None,
                }],
                enabled: true,
            },
            authentication_edit: crate::AuthenticationEdit::SetApiKey {
                value: "synthetic-key".into(),
            },
            quota_authentication_edit: None,
        })
        .unwrap() else {
            panic!("provider response")
        };
        let key = &saved.gateways[0].providers[0].models[0].record_key;
        for message in history["messages"].as_array_mut().unwrap() {
            if message["role"] == "user" {
                message["turnSettings"] = serde_json::json!({
                    "model":{"provider":"velune","modelId":"auto"},
                    "route":{"modelRecordKey":key,"modelId":"shared-model-name"},"effort":"high"
                });
            }
        }
        fs::write(fixture.0.join("edit-history.json"), history.to_string()).unwrap();
        fs::write(fixture.0.join("release-model"), []).unwrap();
        let id = fixture.id("edit");
        let view = snapshot(&service, id.clone());
        let turn = crate::ComposedTurn {
            text: "replacement".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
            ignore_daily_limit: false,
        };
        if let Some(placement) = placement {
            let edit = view
                .follow_up
                .editable
                .iter()
                .find(|edit| edit.message_id.ends_with("edited-user:0"))
                .unwrap();
            execute(Command::EditMessage {
                submission_id: None,
                runtime_id: "pi".into(),
                conversation_id: id,
                message_id: edit.message_id.clone(),
                placement,
                target_runtime_id: None,
                expected_revision: edit.revision.clone(),
                selection: None,
                turn,
            })
            .unwrap();
        } else {
            execute(Command::SendTurn {
                submission_id: None,
                source_runtime_id: "pi".into(),
                conversation_id: id,
                target_runtime_id: "pi".into(),
                selection: None,
                turn,
            })
            .unwrap();
        }
        fixture.wait("delivered-settings");
        delivered.push(
            serde_json::from_slice::<serde_json::Value>(
                &fs::read(fixture.0.join("delivered-settings")).unwrap(),
            )
            .unwrap(),
        );
        close_after_cleanup(&service);
    }
    assert_eq!(delivered[0]["provider"], "velune");
    assert_eq!(delivered[0]["model"], "auto");
    assert_eq!(delivered[0]["effort"], "high");
    assert_eq!(delivered[1], delivered[0], "in-place edit");
    assert_eq!(delivered[2], delivered[0], "fork edit");
}
