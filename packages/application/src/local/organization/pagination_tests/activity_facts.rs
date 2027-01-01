use super::*;
use std::collections::HashSet;
use velune_application_api::{
    ConversationMenuTarget, LoadedConversationFacts, LoadedConversationSearch,
    LoadedConversationWindow, conversation_menu_operations,
};
use velune_conversation::{
    ApprovalMode, AsyncQuestionDelivery, ExecutionKind, InteractionKind, InteractionQuestion,
    RuntimeInteraction,
};

fn direct_app(fixture: &Fixture) -> crate::Application {
    crate::Application::open(Options {
        home_directory: fixture.0.to_path_buf(),
        resources_directory: fixture.0.to_path_buf(),
    })
    .unwrap()
}

fn question(id: &str, blocking: bool) -> RuntimeInteraction {
    RuntimeInteraction {
        id: id.into(),
        tool_id: None,
        source: None,
        kind: if blocking {
            InteractionKind::UserInput {
                questions: vec![InteractionQuestion {
                    id: "q".into(),
                    text: "Question".into(),
                    options: vec![],
                    secret: false,
                    default_text: None,
                    multiline: false,
                    allow_other: true,
                    multiple: false,
                }],
            }
        } else {
            InteractionKind::AsyncUserInput {
                questions: vec![InteractionQuestion {
                    id: "q".into(),
                    text: "Question".into(),
                    options: vec![],
                    secret: false,
                    default_text: None,
                    multiline: false,
                    allow_other: true,
                    multiple: false,
                }],
                delivery: AsyncQuestionDelivery::NativeReply,
            }
        },
    }
}

fn approval(id: &str, mode: ApprovalMode) -> RuntimeInteraction {
    RuntimeInteraction {
        id: id.into(),
        tool_id: None,
        source: None,
        kind: InteractionKind::Approval {
            title: "Approval".into(),
            detail: "Details".into(),
            options: vec![],
            mode,
        },
    }
}

fn snapshot_from_summary(
    summary: crate::conversation::ConversationSummary,
) -> crate::conversation::ConversationSnapshot {
    crate::conversation::ConversationSnapshot {
        revision: 1,
        context_runtime_id: summary.runtime_id.clone(),
        conversation: summary,
        resource_id: None,
        model_record_key: None,
        run_state: RunState::Idle,
        messages: vec![],
        work_notification_ids: vec![],
        retained_reply_ids: vec![],
        executions: Default::default(),
        transcript_turns: vec![],
        transcript_items: vec![],
        transcript_outline: vec![],
        transcript_message_identities: vec![],
        message_identity_confirmations: vec![],
        pending_interactions: vec![],
        actions: crate::conversation::ConversationActions {
            input_access: Default::default(),
            can_send: true,
            can_cancel: false,
            can_switch: true,
        },
        follow_up: Default::default(),
        sub_agents: vec![],
        collaborators: vec![],
    }
}

fn opened_fixture() -> (Fixture, crate::Application, String) {
    let fixture = Fixture::new(false);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Status;
    fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut app = direct_app(&fixture);
    let host = host_snapshot(&mut app);
    let row = host
        .conversations
        .iter()
        .find(|row| row.conversation.id == "synthetic:0-0")
        .expect("fixture row")
        .clone();
    app.runtime.session.active_state =
        ActiveState::History(Box::new(snapshot_from_summary(row.conversation).into()));
    (fixture, app, "synthetic:0-0".into())
}

fn replace_open_snapshot(
    app: &mut crate::Application,
    mutate: impl FnOnce(&mut crate::conversation::ConversationSnapshot),
) {
    let mut snapshot = app.runtime.session.projected().unwrap().clone();
    mutate(&mut snapshot);
    app.runtime.session.active_state = ActiveState::History(Box::new(snapshot.into()));
}

fn host_snapshot(app: &mut crate::Application) -> crate::ConfigurationSnapshot {
    let view = ClientViewId("activity-facts".into());
    let Response::ReadConfiguration(host) = app
        .execute_command(Command::ReadConfiguration, false, &view)
        .unwrap()
    else {
        panic!("configuration response")
    };
    host
}

fn group_membership(
    rows: &[crate::ListedConversation],
    id: &str,
) -> BTreeSet<ConversationGroupKey> {
    rows.iter()
        .filter(|row| row.conversation.id == id)
        .filter_map(|row| row.group.clone())
        .collect()
}

struct ActivityEvidence {
    host_keys: BTreeSet<ConversationGroupKey>,
    shared_keys: BTreeSet<ConversationGroupKey>,
    waiting: bool,
    running: bool,
    blocks_send: bool,
    stop: bool,
    resume: bool,
    attention_count: u32,
    native_only_attention_count: u32,
}

fn compare_activity_projection(app: &mut crate::Application, id: &str) -> ActivityEvidence {
    let host = host_snapshot(app);
    let host_keys = group_membership(&host.conversations, id);
    let activity = app.runtime.conversation_activity(0);
    let facts: HashMap<_, _> = activity
        .sessions
        .iter()
        .map(|fact| (fact.conversation_id.as_str(), fact))
        .collect();
    let exact = facts.get(id).copied();
    let waiting = exact.is_some_and(|fact| fact.needs_attention);
    let running = exact.is_some_and(|fact| fact.running);
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut source_groups: HashMap<String, Vec<ConversationGroupKey>> = HashMap::new();
    for row in &host.conversations {
        if seen.insert(row.conversation.id.clone()) {
            rows.push(row.clone());
        }
        if let Some(group) = &row.group {
            let groups = source_groups
                .entry(row.conversation.id.clone())
                .or_default();
            if !groups.contains(group) {
                groups.push(group.clone());
            }
        }
    }
    let index = rows
        .iter()
        .position(|row| row.conversation.id == id)
        .expect("the opened row is listed");
    let input: Vec<_> = rows
        .iter()
        .map(|row| {
            let summary = &row.conversation;
            LoadedConversationFacts {
                id: summary.id.clone(),
                runtime_id: summary.runtime_id.clone(),
                title: summary.title.display_text().to_string(),
                created_at_unix_ms: summary.created_at_unix_ms,
                project: row.project.clone(),
                initiator: summary.initiator,
                pinned: row.pinned,
                archived: row.archived,
                child: summary.parent_conversation_id.is_some(),
                activity: facts.get(summary.id.as_str()).map(|fact| (*fact).clone()),
                failed: row.failed,
                unread: row.unread,
                search_context: vec![],
                positions: row.positions,
                source_groups: source_groups.get(&summary.id).cloned().unwrap_or_default(),
            }
        })
        .collect();
    let projected = LoadedConversationWindow::new(input).project(
        host.conversation_groups.clone(),
        host.conversation_browser_preferences.clone(),
        false,
        LoadedConversationSearch::None,
        true,
    );
    let shared_keys: BTreeSet<_> = projected
        .iter()
        .filter(|group| group.indices.contains(&(index as u32)))
        .map(|group| group.group.key.clone())
        .collect();
    assert_eq!(
        shared_keys, host_keys,
        "host grouping and the shared client projection must use one activity answer"
    );
    for group in &projected {
        if let Some(host_group) = host
            .conversation_groups
            .iter()
            .find(|candidate| candidate.key == group.group.key)
        {
            assert_eq!(group.group.total, host_group.total);
            assert_eq!(group.group.signals, host_group.signals);
        }
    }
    let target = ConversationMenuTarget {
        manageable: true,
        can_rename: true,
        cohub: false,
        deletable: true,
        activity: exact.cloned(),
        companion_available: false,
        side_chat_supported: false,
        side_chat_open: false,
        nested: false,
        project: None,
        project_moved: false,
        native_id: true,
        xurl: false,
        directory: false,
        archived: false,
        pinned: false,
        status: crate::ConversationActivityStatus::Read,
    };
    let operations = conversation_menu_operations(vec![target], None);
    let stop = operations.iter().any(|operation| {
        operation.action == velune_application_api::ConversationMenuAction::Stop
            && operation.blocked.is_none()
    });
    let resume = operations.iter().any(|operation| {
        operation.action == velune_application_api::ConversationMenuAction::Resume
            && operation.blocked.is_none()
    });
    assert!(
        !(stop && resume),
        "stop and resume must be mutually exclusive"
    );
    ActivityEvidence {
        host_keys,
        shared_keys,
        waiting,
        running,
        blocks_send: exact.is_some_and(|fact| fact.blocks_idle_submission),
        stop,
        resume,
        attention_count: exact.map_or(0, |fact| fact.attention_count),
        native_only_attention_count: exact.map_or(0, |fact| fact.native_only_attention_count),
    }
}

fn status_key(status: crate::config::ConversationStatusGroup) -> ConversationGroupKey {
    ConversationGroupKey::Status { status }
}

#[test]
fn a_stopped_visible_async_question_is_attention_without_blocking_sending() {
    use crate::config::ConversationStatusGroup as Status;
    let (_fixture, mut app, id) = opened_fixture();
    replace_open_snapshot(&mut app, |snapshot| {
        snapshot.run_state = RunState::Idle;
        snapshot.actions.can_cancel = false;
        snapshot.pending_interactions = vec![question("async-idle", false)];
    });
    let evidence = compare_activity_projection(&mut app, &id);
    let (host, shared) = (evidence.host_keys.clone(), evidence.shared_keys.clone());
    let (waiting, running, blocks_send, stop) = (
        evidence.waiting,
        evidence.running,
        evidence.blocks_send,
        evidence.stop,
    );
    assert!(host.contains(&status_key(Status::Attention)));
    assert!(host.contains(&status_key(Status::Idle)));
    assert_eq!(host, shared);
    assert!(waiting, "the visible async question needs attention");
    assert!(!running);
    assert!(!blocks_send, "attention alone must not block sending");
    assert!(!stop);
}

#[test]
fn a_running_visible_async_question_is_attention_and_running() {
    use crate::config::ConversationStatusGroup as Status;
    let (_fixture, mut app, id) = opened_fixture();
    replace_open_snapshot(&mut app, |snapshot| {
        snapshot.run_state = RunState::Running;
        snapshot.actions.can_cancel = true;
        snapshot.pending_interactions = vec![question("async-running", false)];
        snapshot.executions.records = vec![velune_conversation::ExecutionRecord {
            id: "execution".into(),
            kind: ExecutionKind::UserTurn,
            message_ids: vec![],
            outcome: None,
            membership: Default::default(),
            replay_through: None,
            runs: vec![],
        }];
        snapshot.executions.current = Some(velune_conversation::Activity {
            id: "activity".into(),
            execution_id: "execution".into(),
            ended: false,
        });
    });
    let evidence = compare_activity_projection(&mut app, &id);
    let (host, shared) = (evidence.host_keys.clone(), evidence.shared_keys.clone());
    let (waiting, running, stop) = (evidence.waiting, evidence.running, evidence.stop);
    for expected in [Status::Attention, Status::Running] {
        assert!(host.contains(&status_key(expected)), "{host:?}");
    }
    assert_eq!(host, shared);
    assert!(waiting);
    assert!(running);
    assert!(
        stop,
        "the core-issued stop target remains the only stop qualification"
    );
}

#[test]
fn a_side_chat_blocking_question_is_parent_attention_without_blocking_parent_sending() {
    use crate::config::ConversationStatusGroup as Status;
    let (_fixture, mut app, id) = opened_fixture();
    replace_open_snapshot(&mut app, |snapshot| {
        snapshot.run_state = RunState::Idle;
        snapshot.actions.can_cancel = false;
        snapshot.pending_interactions = vec![];
    });
    let parent = app.runtime.session.projected().unwrap().clone();
    let mut side_snapshot = parent.clone();
    side_snapshot.pending_interactions = vec![question("side-question", true)];
    let side = session::SideChat {
        parent_id: id.clone(),
        first_question: "Question".into(),
        last_choice: None,
        unread: false,
        expires_at: None,
        id: "side:test".into(),
        title: crate::conversation::ConversationTitle::Untitled,
        reference: side_snapshot.clone(),
        prior: vec![],
        prior_executions: Default::default(),
        prior_work_notification_ids: vec![],
        segment: 0,
        context: String::new(),
        context_pending: false,
        inherited: Default::default(),
    };
    let mut side_session = session::Session::default();
    side_session.active_state = ActiveState::History(Box::new(side_snapshot.into()));
    side_session.side = Some(side);
    app.runtime.parked.push(side_session);
    let evidence = compare_activity_projection(&mut app, &id);
    let (host, shared) = (evidence.host_keys.clone(), evidence.shared_keys.clone());
    let (waiting, running, blocks_send) =
        (evidence.waiting, evidence.running, evidence.blocks_send);
    assert!(host.contains(&status_key(Status::Attention)), "{host:?}");
    assert_eq!(host, shared);
    assert!(waiting);
    assert!(!running);
    assert!(
        !blocks_send,
        "a side-chat question must not block the parent composer"
    );
}

#[test]
fn native_only_approval_is_attention_but_not_an_ordinary_local_reply() {
    use crate::config::ConversationStatusGroup as Status;
    let (_fixture, mut app, id) = opened_fixture();
    replace_open_snapshot(&mut app, |snapshot| {
        snapshot.run_state = RunState::Idle;
        snapshot.actions.can_cancel = false;
        snapshot.pending_interactions = vec![approval("native-only", ApprovalMode::NativeOnly)];
    });
    let evidence = compare_activity_projection(&mut app, &id);
    let (host, shared) = (evidence.host_keys.clone(), evidence.shared_keys.clone());
    let (waiting, running) = (evidence.waiting, evidence.running);
    assert!(host.contains(&status_key(Status::Attention)));
    assert_eq!(host, shared);
    assert!(waiting);
    assert!(!running);
    assert_eq!(evidence.attention_count, 1);
    assert_eq!(evidence.native_only_attention_count, 1);
}

#[test]
fn a_stopping_turn_is_running_and_can_force_stop_instead_of_resume() {
    use crate::config::ConversationStatusGroup as Status;
    let (_fixture, mut app, id) = opened_fixture();
    replace_open_snapshot(&mut app, |snapshot| {
        snapshot.run_state = RunState::Stopping;
        snapshot.actions.can_cancel = true;
        snapshot.pending_interactions = vec![];
        snapshot.executions.records = vec![velune_conversation::ExecutionRecord {
            id: "execution".into(),
            kind: ExecutionKind::UserTurn,
            message_ids: vec![],
            outcome: None,
            membership: Default::default(),
            replay_through: None,
            runs: vec![],
        }];
        snapshot.executions.current = Some(velune_conversation::Activity {
            id: "activity".into(),
            execution_id: "execution".into(),
            ended: false,
        });
    });
    let evidence = compare_activity_projection(&mut app, &id);
    let (host, shared) = (evidence.host_keys.clone(), evidence.shared_keys.clone());
    let (running, stop, resume) = (evidence.running, evidence.stop, evidence.resume);
    assert!(host.contains(&status_key(Status::Running)), "{host:?}");
    assert_eq!(host, shared);
    assert!(running);
    assert!(
        stop,
        "stopping still owns a force-stop target, never a resume action"
    );
    assert!(!resume);
}
