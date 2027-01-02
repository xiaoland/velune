use super::*;
use crate::conversation::{ConversationActions, ConversationSummary};

fn resolve_snapshot(
    snapshot: &ConversationSnapshot,
    state: SubmissionState,
) -> SubmissionAdmission {
    SubmissionAdmission::resolve(&ConversationHead::from_native_state(snapshot), state)
}

fn snapshot(run_state: RunState) -> ConversationSnapshot {
    ConversationSnapshot {
        retained_reply_ids: Vec::new(),
        work_notification_ids: Vec::new(),
        revision: 1,
        context_runtime_id: "runtime".into(),
        conversation: ConversationSummary {
            id: "runtime:synthetic".into(),
            title: crate::conversation::ConversationTitle::Untitled,
            runtime_id: "runtime".into(),
            cwd: None,
            updated_at_unix_ms: None,
            created_at_unix_ms: None,
            parent_conversation_id: None,
            fork_parent_id: None,
            initiator: None,
            native_read_state: None,
            native_activity: None,
            can_rename: false,
            can_delete: false,
        },
        resource_id: None,
        model_record_key: None,
        run_state,
        messages: Vec::new(),
        executions: Default::default(),
        transcript_turns: Vec::new(),
        transcript_items: Vec::new(),
        transcript_outline: Vec::new(),
        transcript_message_identities: Vec::new(),
        message_identity_confirmations: Vec::new(),
        pending_interactions: Vec::new(),
        actions: ConversationActions {
            input_access: InputAccess::Editable,
            can_send: true,
            can_cancel: false,
            can_switch: true,
        },
        follow_up: Default::default(),
        sub_agents: Vec::new(),
        collaborators: Vec::new(),
    }
}

#[test]
fn uncertain_control_admits_edit_send_and_queue() {
    for access in [
        InputAccess::CheckingControl,
        InputAccess::ControlUnavailable,
    ] {
        let mut snapshot = snapshot(RunState::Idle);
        CoreRuntime::decorate_input_access(&mut snapshot, access, true);
        assert!(CoreRuntime::check_input_access(snapshot.actions.input_access).is_ok());
        let admission = resolve_snapshot(&snapshot, Default::default());
        assert!(admission.send.is_ok());
        assert!(admission.accept_queue.is_ok());
    }
}

#[test]
fn confirmed_external_control_blocks_edit_send_and_queue() {
    let mut snapshot = snapshot(RunState::Idle);
    CoreRuntime::decorate_input_access(&mut snapshot, InputAccess::ExternalController, true);
    assert_eq!(
        snapshot.actions.input_access,
        InputAccess::ExternalController
    );
    assert!(CoreRuntime::check_input_access(snapshot.actions.input_access).is_err());
    let admission = resolve_snapshot(&snapshot, Default::default());
    assert!(admission.send.is_err());
    assert!(admission.accept_queue.is_err());
}

#[test]
fn late_queue_acceptance_does_not_offer_queue_in_an_idle_editor() {
    for run_state in [RunState::Idle, RunState::Failed] {
        let admission = resolve_snapshot(
            &snapshot(run_state),
            SubmissionState {
                cancel_requested: true,
                ..Default::default()
            },
        );
        assert!(admission.send.is_ok());
        assert!(admission.accept_queue.is_ok());
        assert!(!admission.offer_queue);
        assert!(!admission.can_steer);
    }
}

#[test]
fn retry_waiting_accepts_queue_but_preserves_native_steer_eligibility() {
    let snapshot = snapshot(RunState::Running);
    let mut state = SubmissionState {
        turn_running: true,
        ..Default::default()
    };
    let waiting = resolve_snapshot(&snapshot, state);
    assert!(waiting.send.is_err());
    assert!(waiting.accept_queue.is_ok());
    assert!(waiting.offer_queue);
    assert!(!waiting.can_steer);
    state.native_can_steer = true;
    assert!(resolve_snapshot(&snapshot, state).can_steer);
    state.cancel_requested = true;
    let stopping = resolve_snapshot(&snapshot, state);
    assert!(stopping.accept_queue.is_err());
    assert!(!stopping.offer_queue && !stopping.can_steer);
}

#[test]
fn submission_restrictions_apply_to_both_projection_and_queue_acceptance() {
    for access in [
        InputAccess::CheckingControl,
        InputAccess::ExternalController,
        InputAccess::ControlUnavailable,
        InputAccess::ExternalExecution,
        InputAccess::ReadOnly,
    ] {
        let mut snapshot = snapshot(RunState::Running);
        snapshot.actions.input_access = access;
        let admission = resolve_snapshot(
            &snapshot,
            SubmissionState {
                turn_running: true,
                native_can_steer: true,
                ..Default::default()
            },
        );
        assert!(admission.send.is_err() && admission.accept_queue.is_err());
        assert!(!admission.offer_queue && !admission.can_steer);
    }
    for run_state in [RunState::Stopping, RunState::Elsewhere] {
        let admission = resolve_snapshot(&snapshot(run_state), Default::default());
        assert!(admission.send.is_err() && admission.accept_queue.is_err());
        assert!(!admission.offer_queue && !admission.can_steer);
    }
}

#[test]
fn side_chats_keep_sending_without_gaining_queue_or_steer() {
    let mut state = SubmissionState {
        side_chat: true,
        native_can_steer: true,
        ..Default::default()
    };
    let idle = resolve_snapshot(&snapshot(RunState::Idle), state);
    assert!(idle.send.is_ok());
    assert!(idle.accept_queue.is_err());
    state.turn_running = true;
    let running = resolve_snapshot(&snapshot(RunState::Running), state);
    assert!(!running.offer_queue && !running.can_steer);
}

#[test]
fn pending_interactions_block_a_new_turn_without_rejecting_the_running_queue() {
    let mut view = snapshot(RunState::Idle);
    view.pending_interactions
        .push(crate::conversation::RuntimeInteraction {
            source: None,
            tool_id: None,
            id: "approval".into(),
            kind: crate::conversation::InteractionKind::Approval {
                mode: Default::default(),
                title: "Synthetic approval".into(),
                detail: String::new(),
                options: Vec::new(),
            },
        });
    view.follow_up.can_resume = true;
    resolve_snapshot(&view, SubmissionState::default()).apply(&mut view);
    assert!(!view.actions.can_send && !view.follow_up.can_resume);
    view.run_state = RunState::Running;
    view.actions.can_send = false;
    let running = resolve_snapshot(
        &view,
        SubmissionState {
            turn_running: true,
            ..Default::default()
        },
    );
    assert!(running.accept_queue.is_ok() && running.offer_queue);
}

fn fork_turn(id: &str, is_running: bool, can_fork: bool) -> crate::conversation::TranscriptTurn {
    crate::conversation::TranscriptTurn {
        id: id.into(),
        user_message_id: format!("{id}:user"),
        segments: vec![velune_conversation::TranscriptSegment {
            is_running: false,
            shows_turn_details: true,
            id: "segment".into(),
            work_message_ids: Vec::new(),
            work_steps: Vec::new(),
            work_status: Vec::new(),
            live: None,
            reply: Some(format!("{id}:reply")).map(|message_id: String| {
                velune_conversation::TranscriptBlockRange {
                    id: message_id.clone(),
                    message_id,
                    start: 0,
                    end: 1,
                }
            }),
        }],
        duration_ms: None,
        is_running,
        can_fork,
        outcome: None,
        settings: None,
        usage: None,
    }
}

#[test]
fn control_projection_preserves_forks_and_fork_only_edits_without_changing_the_source() {
    for access in [
        InputAccess::CheckingControl,
        InputAccess::ExternalController,
        InputAccess::ControlUnavailable,
        InputAccess::ExternalExecution,
        InputAccess::ReadOnly,
    ] {
        let mut source = snapshot(RunState::Idle);
        source.actions.input_access = access;
        source.follow_up.can_resume = true;
        source.follow_up.can_compact = true;
        source.follow_up.can_fork = true;
        source.transcript_turns = vec![
            fork_turn("completed", false, true),
            fork_turn("running", true, false),
        ];
        source
            .follow_up
            .editable
            .push(crate::conversation::EditableMessage {
                revision: None,
                message_id: "user-message".into(),
                in_place: true,
                delete_only: false,
                delete_following: false,
                following_turns: None,
            });
        let mut delivered = source.clone();
        resolve_snapshot(&delivered, SubmissionState::default()).apply(&mut delivered);
        assert!(!delivered.actions.can_send);
        assert!(!delivered.follow_up.can_queue && !delivered.follow_up.can_steer);
        assert!(!delivered.follow_up.can_resume && !delivered.follow_up.can_compact);
        assert!(delivered.follow_up.can_fork);
        assert!(delivered.transcript_turns[0].can_fork);
        assert!(!delivered.transcript_turns[1].can_fork);
        assert_eq!(delivered.follow_up.editable.len(), 1);
        assert_eq!(delivered.follow_up.editable[0].message_id, "user-message");
        assert!(!delivered.follow_up.editable[0].in_place);
        assert!(source.actions.can_send && source.follow_up.can_resume);
        assert!(source.follow_up.editable[0].in_place);
        assert!(source.transcript_turns[0].can_fork);
        let wire = super::super::delivery::TranscriptDelivery::new().snapshot(
            delivered,
            &std::collections::BTreeSet::new(),
            Default::default(),
        );
        assert!(wire.follow_up.can_fork);
        assert!(wire.transcript_turns[0].can_fork);
        assert!(!wire.transcript_turns[1].can_fork);
    }
    for handoff in [ControlHandoff::Releasing, ControlHandoff::Released] {
        let mut view = snapshot(RunState::Idle);
        view.follow_up.control_handoff = Some(handoff);
        view.follow_up.can_fork = true;
        view.transcript_turns
            .push(fork_turn("completed", false, true));
        resolve_snapshot(&view, SubmissionState::default()).apply(&mut view);
        assert!(!view.follow_up.can_fork);
        assert!(!view.transcript_turns[0].can_fork);
    }
}

#[test]
fn async_questions_allow_input_and_dismissal_survives_reload() {
    use crate::conversation::{
        InteractionKind, InteractionQuestion, RuntimeInteraction, RuntimeInteractionReply,
    };
    let mut source = snapshot(RunState::Idle);
    source.pending_interactions.push(RuntimeInteraction {
        source: None,
        tool_id: None,
        id: "codex-async:question".into(),
        kind: InteractionKind::AsyncUserInput {
            delivery: crate::conversation::AsyncQuestionDelivery::ConversationInput,
            questions: vec![InteractionQuestion {
                id: "0".into(),
                text: "Question".into(),
                options: vec![],
                secret: false,
                default_text: None,
                multiline: false,
                allow_other: true,
                multiple: false,
            }],
        },
    });
    assert!(resolve_snapshot(&source, Default::default()).send.is_ok());
    let mut linked = source.clone();
    linked.conversation.runtime_id = "source-runtime".into();
    linked.context_runtime_id = "execution-runtime".into();
    let request = super::super::native_composition::async_turn_request(
        &ConversationHead::from_native_state(&linked),
        "answer".into(),
    );
    assert_eq!(request.source_runtime_id, "source-runtime");
    assert_eq!(request.runtime_id, "execution-runtime");
    assert_eq!(request.conversation_id, linked.conversation.id);
    let root = std::env::temp_dir().join(format!("velune-async-question-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let options = crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    };
    let mut application = crate::Application::open(options.clone()).unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "runtime".into(),
        name: "Synthetic".into(),
        type_id: RuntimeKind::Acp,
        gateway_id: String::new(),
        settings: Default::default(),
    }];
    core.session.active_state = ActiveState::History(Box::new(source.clone().into()));
    let failed = core.reply_runtime_interaction(
        "runtime",
        "codex-async:question",
        RuntimeInteractionReply::Answers {
            answers: vec![crate::conversation::InteractionAnswer {
                question_id: "0".into(),
                values: vec!["answer".into()],
            }],
        },
    );
    assert!(failed.is_err());
    assert!(
        core.organization
            .conversations
            .iter()
            .all(|mark| mark.resolved_async_questions.is_empty())
    );
    assert_eq!(
        core.current_snapshot().unwrap().pending_interactions.len(),
        1
    );
    let visible = core.active_conversations();
    let fact = visible
        .iter()
        .find(|entry| entry.conversation_id == source.conversation.id)
        .expect("visible async question activity");
    assert_eq!(fact.attention_count, 1);
    assert!(fact.needs_attention && !fact.blocks_idle_submission);
    let mut expired = source.clone();
    let mut rpc = expired.pending_interactions[0].clone();
    rpc.id = "native-request".into();
    if let InteractionKind::AsyncUserInput { delivery, .. } = &mut rpc.kind {
        *delivery = crate::conversation::AsyncQuestionDelivery::NativeReply;
    }
    expired.pending_interactions.push(rpc);
    core.session.active_state = ActiveState::History(Box::new(expired.into()));
    core.invalidate_execution().unwrap();
    assert_eq!(
        core.current_snapshot().unwrap().pending_interactions.len(),
        1
    );
    assert!(
        core.reply_runtime_interaction(
            "runtime",
            "native-request",
            RuntimeInteractionReply::Cancel
        )
        .is_err()
    );
    assert!(core.session.send_queue.is_empty());

    let view = core
        .reply_runtime_interaction(
            "runtime",
            "codex-async:question",
            RuntimeInteractionReply::Cancel,
        )
        .unwrap()
        .snapshot
        .unwrap();
    assert!(view.pending_interactions.is_empty());
    assert!(
        core.active_conversations()
            .iter()
            .all(|entry| entry.attention_count == 0)
    );

    let mut retry_source = source.clone();
    retry_source.pending_interactions[0].id = "codex-async:retry".into();
    core.session.active_state = ActiveState::History(Box::new(retry_source.into()));
    let marks_path = root.join("conversation-organization.json");
    std::fs::rename(&marks_path, root.join("previous-organization.json")).unwrap();
    std::fs::create_dir(&marks_path).unwrap();
    assert!(
        core.reply_runtime_interaction(
            "runtime",
            "codex-async:retry",
            RuntimeInteractionReply::Cancel
        )
        .is_err()
    );
    assert!(
        core.current_snapshot()
            .unwrap()
            .pending_interactions
            .is_empty()
    );
    assert!(core.async_question_marks_retry_at.is_some());
    std::fs::remove_dir(&marks_path).unwrap();
    core.async_question_marks_retry_at = Some(std::time::Instant::now());
    core.current_snapshot();
    assert!(core.async_question_marks_retry_at.is_none());
    assert!(marks_path.is_file());
    drop(application);
    let mut application = crate::Application::open(options).unwrap();
    application.runtime.session.active_state = ActiveState::History(Box::new(source.into()));
    assert!(
        application
            .runtime
            .current_snapshot()
            .unwrap()
            .pending_interactions
            .is_empty()
    );
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn idle_parent_history_alone_does_not_clear_the_viewed_childs_loading_state() {
    let root = std::env::temp_dir().join(format!("velune-child-loading-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    let parent = snapshot(RunState::Idle);
    let mut child = snapshot(RunState::Elsewhere);
    child.conversation.parent_conversation_id = Some(parent.conversation.id.clone());
    child.conversation.id = "runtime:child".into();
    child.actions.can_send = false;
    let mut parked_parent = session::Session::default();
    parked_parent.set_history(parent);
    core.parked.push(parked_parent);
    core.session.active_state = ActiveState::History(Box::new(child.into()));
    core.follow_source();
    let view = core.native_snapshot().unwrap();
    assert_eq!(view.run_state, RunState::Elsewhere);
    assert!(!view.actions.can_send);
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn maintenance_accepts_queue_but_child_contexts_remain_read_only() {
    let idle = snapshot(RunState::Idle);
    let compacting = resolve_snapshot(
        &idle,
        SubmissionState {
            compacting: true,
            ..Default::default()
        },
    );
    assert!(compacting.send.is_err() && compacting.accept_queue.is_ok());
    assert!(compacting.offer_queue && !compacting.can_steer);
    let mut child = idle;
    child.conversation.parent_conversation_id = Some("parent".into());
    let admission = resolve_snapshot(&child, Default::default());
    assert!(admission.send.is_err() && admission.accept_queue.is_err());
}

#[test]
fn late_queue_command_keeps_the_stopped_conversations_pause() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-queue-admission-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "runtime".into(),
        name: "Synthetic ACP".into(),
        type_id: RuntimeKind::Acp,
        gateway_id: String::new(),
        settings: Default::default(),
    }];
    core.session.active_state = ActiveState::History(Box::new(snapshot(RunState::Idle).into()));
    core.session.compacting = true;
    let queued = core
        .send_queue(
            "runtime:synthetic",
            crate::SendQueueOperation::Add {
                source_runtime_id: "runtime".into(),
                target_runtime_id: "runtime".into(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "during compaction".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: vec![],
                },
            },
        )
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(queued.follow_up.queue.len(), 1);
    assert!(queued.follow_up.can_queue);
    assert!(queued.follow_up.paused.is_none());
    let id = queued.follow_up.queue[0].id.clone();
    core.send_queue(
        "runtime:synthetic",
        crate::SendQueueOperation::Edit {
            id: id.clone(),
            text: "changed during compaction".into(),
        },
    )
    .unwrap();
    core.send_queue(
        "runtime:synthetic",
        crate::SendQueueOperation::Remove {
            id,
            expected_revision: None,
        },
    )
    .unwrap();
    core.session.compacting = false;
    core.session.cancel_requested = true;
    core.follow_finished_turn(crate::TurnOutcome::Cancelled);
    let result = core
        .send_queue(
            "runtime:synthetic",
            crate::SendQueueOperation::Add {
                source_runtime_id: "runtime".into(),
                target_runtime_id: "runtime".into(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "queued before stop completed".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
            },
        )
        .unwrap();
    let view = result.snapshot.unwrap();
    assert_eq!(view.follow_up.queue.len(), 1);
    assert_eq!(
        view.follow_up.paused,
        Some(crate::conversation::QueuePause::TurnStopped)
    );
    assert!(!view.follow_up.can_queue);
    assert!(view.actions.can_send);
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn acp_rejects_managed_submission_before_starting_a_native_process() {
    check_managed_selection_rejection(RuntimeKind::Acp);
}

#[test]
fn devin_rejects_managed_submission_before_starting_a_native_process() {
    check_managed_selection_rejection(RuntimeKind::Devin);
}

fn check_managed_selection_rejection(kind: RuntimeKind) {
    let root = std::env::temp_dir().join(format!(
        "velune-acp-admission-{:x}",
        getrandom::u64().unwrap()
    ));
    std::fs::create_dir(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "runtime".into(),
        name: format!("Synthetic {kind}"),
        type_id: kind,
        gateway_id: String::new(),
        settings: std::collections::BTreeMap::from([(
            "binary".into(),
            root.join("nonexistent-synthetic-agent")
                .to_string_lossy()
                .into_owned(),
        )]),
    }];
    let mut source = snapshot(RunState::Idle);
    for i in 0..2 {
        source.messages.push(velune_conversation::Message {
            id: format!("m-{i}"),
            completed: true,
            role: if i % 2 == 0 {
                velune_conversation::MessageRole::User
            } else {
                velune_conversation::MessageRole::Assistant
            },
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![velune_conversation::MessageBlock::Text {
                text: format!("synthetic message {i}"),
            }],
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
    }
    core.session.set_history(source);
    let before = core.current_snapshot().unwrap().messages;
    let result = core.send_turn(super::super::conversations::TurnRequest {
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        conversation_id: "runtime:synthetic".into(),
        source_runtime_id: "runtime".into(),
        runtime_id: "runtime".into(),
        selection: Some(crate::ModelSelection::Managed {
            model_record_key: "unsupported".into(),
        }),
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: "hi".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    });
    let err = result.expect_err("native model selection must be enforced before launch");
    assert!(
        matches!(&err, RuntimeError::Unsupported(..)),
        "{kind}: {err}"
    );
    assert_eq!(core.current_snapshot().unwrap().messages, before);
    assert!(matches!(core.session.active_state, ActiveState::History(_)));
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}
