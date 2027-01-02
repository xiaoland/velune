use super::*;
use crate::conversation::{ControlHandoff, ExecutionKind, TurnOutcome};
use serde_json::Value;
use velune_agent_runtime::{
    execution::ExecutionTarget,
    history::{self, HistoryConfig},
    transcript::{TranscriptEvent, TranscriptProjection},
};
use velune_test_support::TempRoot;

fn user(id: &str) -> Value {
    json!({"id":id, "type":"userMessage", "content":[{"type":"text","text":id}]})
}

fn reply(id: &str, phase: &str) -> Value {
    json!({"id":id, "type":"agentMessage", "text":id, "phase":phase})
}

fn application(root: &TempRoot) -> crate::Application {
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("app"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "codex".into(),
        name: "Codex".into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: String::new(),
        settings: Default::default(),
    }];
    app
}

fn replay(mode: &str, turns: Value, parent: Option<&str>) -> ConversationSnapshot {
    replay_with_rollout(mode, turns, parent, None)
}

fn replay_with_rollout(
    mode: &str,
    turns: Value,
    parent: Option<&str>,
    rollout: Option<&str>,
) -> ConversationSnapshot {
    let root = TempRoot::new("codex-turns");
    let binary = root.executable("codex", include_str!("codex/history.py"));
    let mut thread = json!({"id":"worker", "historyMode":mode, "parentThreadId":parent});
    if let Some(content) = rollout {
        thread["path"] = json!(root.write("rollout.jsonl", content));
    }
    root.write(
        "history.json",
        json!({"thread":thread, "turns":turns}).to_string(),
    );
    let cfg = HistoryConfig {
        kind: RuntimeKind::Codex166,
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.path().into()),
        binary,
        node_binary: root.join("node"),
        resources_directory: root.path().into(),
        root: root.path().into(),
        home: root.dir("codex-home"),
    };
    let h = history::read(&cfg, "codex", "worker").unwrap();
    if mode == "paginated" && rollout.is_some() {
        let page = history::read_codex_history_page(&cfg, "codex", "worker", None)
            .unwrap()
            .unwrap();
        assert!(page.older_cursor.is_none());
        assert_eq!(page.history.executions.records, h.executions.records);
        assert_eq!(page.history.messages, h.messages);
    }
    let running = turns.as_array().unwrap().last().unwrap()["status"] == "inProgress";
    let mut snapshot: ConversationSnapshot = serde_json::from_value(json!({
        "revision": 1, "conversation":{
            "id":"codex:worker","runtimeId":"codex", "title":{"source":"untitled"},
            "canRename":false, "canDelete":false, "parentConversationId":parent.map(|p| format!("codex:{p}"))
        },
        "contextRuntimeId":"codex", "runState":if running { "running" } else { "idle" },
        "messages":[], "transcriptItems":[], "transcriptOutline":[], "transcriptMessageIdentities":[],
        "actions":{"inputAccess":"editable","canSend":!running,"canCancel":running,"canSwitch":true}
    })).unwrap();
    snapshot.messages = h.messages.clone();
    snapshot.executions = h.executions.clone();
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::ReplaceSnapshot(&snapshot));
    projection.apply(TranscriptEvent::ExecutionState(snapshot.run_state.clone()));
    snapshot.transcript_turns = projection.turns();
    let mut app = application(&root);
    let core = &mut app.runtime;
    core.stamp_forkable_turns(&mut snapshot);
    snapshot.sub_agents = core.sub_agents(&snapshot);
    snapshot.collaborators = core.collaborators(&snapshot);
    if let Some(parent) = parent {
        core.session.active_state = ActiveState::History(Box::new(snapshot.clone().into()));
        assert_eq!(core.sub_agent_parent(&format!("codex:{parent}")), None);
    }
    snapshot
}

#[test]
fn codex_fork_includes_the_resumed_answer_and_excludes_the_next_request() {
    for mode in ["legacy", "paginated"] {
        let s = replay(
            mode,
            json!([
                {"id":"a","status":"interrupted","items":[user("question")]},
                {"id":"b","status":"completed","items":[reply("answer","final_answer")]},
                {"id":"c","status":"completed","items":[user("next")]}
            ]),
            None,
        );
        let t = &s.transcript_turns;
        assert_eq!(t.len(), 2);
        assert_eq!(s.executions.records.len(), 2);
        let runs = &s.executions.records[0].runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].outcome, Some(TurnOutcome::Cancelled));
        assert_eq!(runs[1].outcome, Some(TurnOutcome::Completed));
        assert_eq!(
            t[0].last_reply().map(|reply| reply.message_id.as_str()),
            Some("answer")
        );
        assert!(t[0].can_fork);
        assert_eq!(CodexForkPoints::new(&s).through("question").unwrap(), "b");
        assert_eq!(CodexForkPoints::new(&s).before("next").unwrap(), "b");
        assert!(CodexForkPoints::new(&s).before("question").is_none());
    }
}

#[test]
fn result_fork_plan_allows_external_control_but_respects_handoff() {
    let root = TempRoot::new("codex-fork-control");
    let mut app = application(&root);
    let core = &mut app.runtime;
    let mut snapshot = replay(
        "legacy",
        json!([
            {"id":"a","status":"completed","items":[user("question"), reply("answer", "final_answer")]}
        ]),
        None,
    );
    snapshot.actions.input_access = crate::conversation::InputAccess::ExternalQueue;
    core.stamp_forkable_turns(&mut snapshot);
    assert!(snapshot.transcript_turns[0].can_fork);
    for handoff in [ControlHandoff::Releasing, ControlHandoff::Released] {
        snapshot.follow_up.control_handoff = Some(handoff);
        core.stamp_forkable_turns(&mut snapshot);
        assert!(!snapshot.transcript_turns[0].can_fork);
    }
}

#[test]
fn steering_a_resumed_turn_keeps_one_execution_in_both_page_and_full_history() {
    let rollout = json!({"type":"event_msg","payload":{"type":"task_started",
        "turn_id":"b","turn_attribution":{"turn_trigger":"velune-resume"}}})
    .to_string();
    for mode in ["legacy", "paginated"] {
        let s = replay_with_rollout(
            mode,
            json!([
                {"id":"a","status":"interrupted","items":[user("question")]},
                {"id":"b","status":"completed","items":[reply("progress","final_answer"),
                    user("steer"),reply("answer","final_answer")]}
            ]),
            None,
            Some(&rollout),
        );
        assert_eq!(s.executions.records.len(), 1);
        assert_eq!(s.executions.records[0].runs.len(), 2);
        let t = &s.transcript_turns;
        assert!(!t[0].can_fork);
        assert_eq!(
            t[0].last_reply().map(|reply| reply.message_id.as_str()),
            Some("progress")
        );
        assert!(t[0].outcome.is_none());
        assert!(t[0].segments[0].work_message_ids.is_empty());
        assert!(CodexForkPoints::new(&s).before("steer").is_none());
        assert_eq!(CodexForkPoints::new(&s).through("steer").unwrap(), "b");
        assert!(t[1].can_fork);
        assert_eq!(
            t[1].last_reply().map(|reply| reply.message_id.as_str()),
            Some("answer")
        );
    }
}

#[test]
fn codex_steer_keeps_both_inputs_readable_but_only_one_native_fork_boundary() {
    for mode in ["legacy", "paginated"] {
        for status in ["inProgress", "completed"] {
            let running = status == "inProgress";
            let mut items = vec![
                user("question"),
                reply("progress", "commentary"),
                user("steer"),
            ];
            if !running {
                items.push(reply("answer", "final_answer"));
            }
            let s = replay(
                mode,
                json!([
                    {"id":"a","status":"completed","items":[user("earlier"),reply("prior","final_answer")]},
                    {"id":"b","status":status,"items":items}
                ]),
                None,
            );
            let t = &s.transcript_turns;
            assert_eq!(t.len(), 3);
            assert!(t[0].can_fork);
            assert_eq!(CodexForkPoints::new(&s).before("question").unwrap(), "a");
            assert!(CodexForkPoints::new(&s).through("question").is_none());
            assert!(CodexForkPoints::new(&s).before("steer").is_none());
            assert!(!t[1].can_fork);
            assert!(t[1].last_reply().is_none() && t[1].outcome.is_none());
            assert_eq!(t[1].segments[0].work_message_ids, ["progress"]);
            assert_eq!(t[2].can_fork, !running);
            assert_eq!(t[2].is_running, running);
            assert_eq!(
                t[2].last_reply().map(|reply| reply.message_id.as_str()),
                (!running).then_some("answer")
            );
            let later = following_edit_turns(&s);
            assert_eq!(later["earlier"], 1);
            assert_eq!(later["question"], 0);
            assert_eq!(later["steer"], 0);
        }
    }
}

fn verify_codex_fork(
    current: &ConversationSnapshot,
    id: &str,
    fresh: &ConversationSnapshot,
    selected: &str,
) -> Result<(), RuntimeError> {
    verify_execution_fork(current, id, fresh, selected, Branching::Codex)
}

#[test]
fn codex_does_not_rewind_an_unseen_input_when_only_its_steer_is_left() {
    let mut shown = replay(
        "paginated",
        json!([
            {"id":"a","status":"completed","items":[user("earlier")]},
            {"id":"b","status":"completed","items":[user("question"),user("steer"),reply("answer","final_answer")]},
            {"id":"c","status":"completed","items":[user("later")]}
        ]),
        None,
    );
    let full = CodexForkPoints::new(&shown);
    assert_eq!(full.before("question"), Some("a"));
    assert_eq!(full.through("steer"), Some("b"));
    assert_eq!(full.before("later"), Some("b"));

    shown.messages.retain(|m| m.id != "question");
    shown.executions.retain(&shown.messages);
    let cropped = CodexForkPoints::new(&shown);
    assert_eq!(cropped.through("earlier"), Some("a"));
    assert!(!cropped.can_rewind("steer"));
    assert!(cropped.through("steer").is_none());
    assert!(cropped.before("later").is_none());
}

#[test]
fn codex_reselects_if_an_earlier_input_of_the_same_ending_turn_changed() {
    let original = replay(
        "paginated",
        json!([{"id":"turn","status":"completed","items":[
            user("question"),user("steer"),reply("answer","final_answer")
        ]}]),
        None,
    );
    verify_codex_fork(&original, "steer", &original, "steer").unwrap();
    let mut changed = original.clone();
    changed.messages[0].blocks = vec![MessageBlock::Text {
        text: "edited".into(),
    }];
    assert!(verify_codex_fork(&original, "steer", &changed, "steer").is_err());
    let regrouped = replay(
        "paginated",
        json!([
            {"id":"before","status":"completed","items":[user("question")]},
            {"id":"turn","status":"completed","items":[user("steer"),reply("answer","final_answer")]}
        ]),
        None,
    );
    assert!(verify_codex_fork(&original, "steer", &regrouped, "steer").is_err());
}

#[test]
fn a_linked_codex_segment_uses_the_same_native_cutoffs_as_a_standalone_thread() {
    let original = replay(
        "paginated",
        json!([{"id":"turn","status":"completed","items":[
            user("question"),reply("progress","commentary"),user("steer"),reply("answer","final_answer")
        ]}]),
        None,
    );
    let mut linked = original.clone();
    linked.conversation.id = "logical".into();
    continuation::namespace_associations(&mut linked, 1);
    for message in &mut linked.messages {
        message.id = continuation::display_id(1, &message.id);
    }
    for turn in &mut linked.transcript_turns {
        turn.user_message_id = continuation::display_id(1, &turn.user_message_id);
    }
    let root = TempRoot::new("codex-linked-fork");
    let mut app = application(&root);
    let core = &mut app.runtime;
    let tail = core.segment_reference(&original).unwrap();
    let mut earlier = tail.clone();
    earlier.native_conversation_id = "codex:previous".into();
    core.conversation_links
        .push(crate::config::ConversationLink {
            id: linked.conversation.id.clone(),
            segments: vec![earlier, tail],
        });
    core.stamp_forkable_turns(&mut linked);
    assert!(!linked.transcript_turns[0].can_fork);
    assert!(linked.transcript_turns[1].can_fork);
    verify_codex_fork(&linked, "segment-1:steer", &original, "steer").unwrap();
}

#[test]
fn a_retry_after_the_displayed_snapshot_requires_reselecting_the_end_of_work() {
    let initial = json!({"id":"a","status":"interrupted","items":[user("question")]});
    let before = replay("legacy", json!([initial]), None);
    let after = replay(
        "legacy",
        json!([initial, {
            "id":"b","status":"completed","turnTrigger":"velune-resume",
            "items":[reply("answer","final_answer")]
        }]),
        None,
    );
    assert!(verify_codex_fork(&before, "question", &after, "question").is_err());
    verify_codex_fork(&after, "question", &after, "question").unwrap();
}

#[test]
fn codex_contacting_parent_never_inverts_ownership() {
    let s = replay(
        "paginated",
        json!([{
            "id":"t", "status":"completed", "items":[{
                "type":"collabAgentToolCall", "id":"op", "tool":"sendMessage", "status":"completed",
                "senderThreadId":"worker", "receiverThreadIds":["parent"], "agentsStates":{"parent":{"status":"running"}}
            }]
        }]),
        Some("parent"),
    );
    assert!(s.sub_agents.is_empty());
    assert_eq!(s.collaborators[0].conversation_id, "codex:parent");
}

#[test]
fn codex_input_free_turn_preserves_previous_result_and_owns_its_own_position() {
    for mode in ["legacy", "paginated"] {
        for status in ["interrupted", "inProgress"] {
            let s = replay(
                mode,
                json!([
                    {"id":"a","status":"completed","items":[user("question"),reply("answer","final_answer")]},
                    {"id":"b","status":status,"items":[]}
                ]),
                None,
            );
            assert_eq!(s.executions.records.len(), 2);
            assert_eq!(s.executions.records[1].kind, ExecutionKind::Independent);
            assert_eq!(s.transcript_turns.len(), 1);
            let t = &s.transcript_turns[0];
            assert_eq!(
                t.last_reply().map(|reply| reply.message_id.as_str()),
                Some("answer")
            );
            assert_eq!(t.outcome, Some(TurnOutcome::Completed));
            assert!(!t.is_running && t.can_fork);
            let mut refreshed = s.executions.clone();
            refreshed.restore(&s.executions, &s.messages);
            assert_eq!(refreshed, s.executions);
            assert_eq!(CodexForkPoints::new(&s).through("question").unwrap(), "a");
        }
    }
}

#[test]
fn agent_preview_uses_the_latest_reply_even_with_hidden_reasoning() {
    use velune_application_api::AgentRecord;
    let mut snapshot = replay(
        "paginated",
        json!([
            {"id":"a","status":"completed","items":[user("question"),reply("first","final_answer"),reply("second","final_answer")]}
        ]),
        None,
    );
    snapshot
        .messages
        .iter_mut()
        .find(|message| message.id == "second")
        .unwrap()
        .blocks
        .insert(
            0,
            crate::conversation::MessageBlock::Reasoning { text: "###".into() },
        );
    assert_eq!(
        AgentRecord::of(&snapshot).last_reply.as_deref(),
        Some("second")
    );
}

#[test]
fn codex_interrupted_agent_never_reuses_an_earlier_answer_or_a_progress_message() {
    use velune_application_api::AgentRecord;
    for items in [
        vec![user("again")],
        vec![user("again"), reply("progress", "commentary")],
    ] {
        let snapshot = replay(
            "paginated",
            json!([
                {"id":"a","status":"completed","items":[user("question"),reply("prior","final_answer")]},
                {"id":"b","status":"interrupted","items":items}
            ]),
            None,
        );
        let record = AgentRecord::of(&snapshot);
        assert_eq!(record.outcome, Some(TurnOutcome::Cancelled));
        assert_eq!(record.last_reply, None);
        assert!(snapshot.transcript_turns[1].last_reply().is_none());
    }
}

#[test]
fn codex_editing_the_first_visible_user_keeps_earlier_native_work() {
    for mode in ["legacy", "paginated"] {
        let s = replay(
            mode,
            json!([
                {"id":"first","status":"completed","items":[reply("note","final_answer")]},
                {"id":"second","status":"completed","items":[user("question"), user("steer")]}
            ]),
            None,
        );
        let points = CodexForkPoints::new(&s);
        assert!(!points.starts_history("question"));
        assert!(points.can_rewind("question"));
        assert_eq!(points.before("question"), Some("first"));
        assert!(!points.can_rewind("steer"));
    }
}

mod resend;

mod legacy;

mod fork_plan;
