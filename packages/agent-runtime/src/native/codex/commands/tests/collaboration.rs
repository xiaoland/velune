use super::*;
use crate::conversation::{AgentOperation, ApprovalAction, MessageBlock, ToolState};

fn collab(tool: &str, status: &str, receivers: &[&str], states: Value) -> Value {
    json!({"type":"collabAgentToolCall","id":"op","tool":tool,"status":status,"senderThreadId":"thread","receiverThreadIds":receivers,"agentsStates":states})
}

#[test]
fn wait_preserves_each_target_and_interruption_is_not_success() {
    let ab = collab(
        "wait",
        "completed",
        &["a", "b"],
        json!({"a":{"status":"completed","message":"done"},"b":{"status":"running"}}),
    );
    let ba = collab(
        "wait",
        "completed",
        &["b", "a"],
        json!({"b":{"status":"completed","message":"done"},"a":{"status":"running"}}),
    );
    let a = project_item(&ab, "codex").unwrap();
    let b = project_item(&ba, "codex").unwrap();
    let call = a.blocks[0].agent_call().unwrap();
    assert_eq!(call.operation, AgentOperation::Wait);
    assert_eq!(call.sender.as_deref(), Some("codex:thread"));
    assert_eq!(call.targets.len(), 2);
    assert_eq!(call.targets[0].conversation_id, "codex:a");
    assert_eq!(call.targets[0].message.as_deref(), Some("done"));
    assert_eq!(call.targets[1].status.as_deref(), Some("running"));
    assert_eq!(
        b.blocks[0].agent_call().unwrap().targets[0].conversation_id,
        "codex:b"
    );
    assert!(a.blocks[0].child_links("codex:thread").next().is_none());
    let stop = project_item(
        &collab("wait", "interrupted", &["a", "b"], json!({})),
        "codex",
    )
    .unwrap();
    assert!(matches!(
        &stop.blocks[0],
        MessageBlock::Tool {
            state: ToolState::Failed,
            interrupted: true,
            ..
        }
    ));
    let shell = project_item(
        &json!({"id":"shell","type":"commandExecution","status":"interrupted","command":"true"}),
        "codex",
    )
    .unwrap();
    assert!(matches!(
        &shell.blocks[0],
        MessageBlock::Tool {
            state: ToolState::Failed,
            interrupted: true,
            ..
        }
    ));
}

#[test]
fn activity_and_unconfirmed_spawns_cannot_grant_control_of_another_thread() {
    let mut f = CommandFixture::new("hold");
    f.start();
    for (status, sender) in [
        ("completed", Value::Null),
        ("completed", json!("foreign")),
        ("inProgress", json!("thread")),
        ("failed", json!("thread")),
    ] {
        let mut item = collab(
            "spawnAgent",
            status,
            &["other"],
            json!({"other":{"status":"pendingInit"}}),
        );
        item["senderThreadId"] = sender;
        let projected = project_item(&item, "codex").unwrap();
        assert!(
            projected.blocks[0]
                .child_links("codex:thread")
                .next()
                .is_none()
        );
        f.session
            .codex_handle_record(json!({
                "method": if status == "inProgress" { "item/started" } else { "item/completed" },
                "params":{"threadId":"thread","turnId":"call","item":item}
            }))
            .unwrap();
        f.session
            .codex_handle_record(json!({
                "method":"turn/started","params":{"threadId":"other","turn":{"id":"other-turn"}}
            }))
            .unwrap();
        assert!(f.session.work().unwrap().is_empty());
        assert!(!f.session.sub_agents.contains("codex:other"));
    }
    for (parent, child) in [
        ("thread", "child"),
        ("child", "nested"),
        ("thread", "nested"),
    ] {
        f.session
            .codex_handle_record(json!({
                "method":"thread/started","params":{"thread":{"id":child,"parentThreadId":parent}}
            }))
            .unwrap();
    }
    f.session
        .codex_handle_record(json!({
            "method":"turn/started","params":{"threadId":"nested","turn":{"id":"nested-turn"}}
        }))
        .unwrap();
    let tasks = f.session.work().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].conversation_id.as_deref(), Some("codex:nested"));
    assert_eq!(
        tasks[0].parent_conversation_id.as_deref(),
        Some("codex:child")
    );
}

#[test]
fn sending_to_a_parent_does_not_create_a_child() {
    let mut f = CommandFixture::new("hold");
    f.start();
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .conversation
        .parent_conversation_id = Some("codex:parent".into());
    let message = collab(
        "sendMessage",
        "completed",
        &["parent"],
        json!({"parent":{"status":"running"}}),
    );
    f.session
        .codex_handle_record(json!({
            "method":"item/completed",
            "params":{"threadId":"thread","turnId":"call","completedAtMs":1000,"item":message}
        }))
        .unwrap();
    assert!(!f.session.sub_agents.contains("codex:parent"));
    // A replayed link or conflicting notification cannot reverse a known parent.
    f.session.sub_agents.insert("codex:parent".into());
    f.session
        .codex_handle_record(json!({
            "method":"thread/started","params":{"thread":{"id":"parent","parentThreadId":"thread"}}
        }))
        .unwrap();
    f.session
        .codex_handle_record(json!({
            "method":"turn/started","params":{"threadId":"parent","turn":{"id":"parent-turn"}}
        }))
        .unwrap();
    assert!(f.session.work().unwrap().is_empty());
    assert!(f.session.codex_interrupt_targets().next().is_none());
}

#[test]
fn identical_questions_and_commands_retain_their_own_source_and_action() {
    let mut f = CommandFixture::new("children-hold");
    f.start();
    f.wait_for_child_turns();
    for (i, child) in ["child-a", "child-b"].iter().enumerate() {
        let approval_id = (i == 1).then_some("11111111-1111-4111-8111-111111111111");
        let kind = if i == 0 { "command" } else { "writeStdin" };
        f.session.codex_handle_record(json!({
            "id":format!("rpc-{i}"),"method":"item/commandExecution/requestApproval",
            "params":{
                "threadId":child,"turnId":format!("turn-{child}"),"itemId":format!("item-{child}"),
                "startedAtMs":1000,"command":"cat note.txt","cwd":"/demo",
                "approvalId":approval_id,"kind":kind,"environmentId":format!("env-{child}")
            }
        })).unwrap();
        f.session
            .codex_handle_record(json!({
                "id":format!("query-{i}"),"method":"item/tool/requestUserInput",
                "params":{
                    "threadId":child,"turnId":format!("turn-{child}"),"itemId":format!("q-{child}"),
                    "isBlocking":true,"questions":[{
                        "id":"q","header":"choice","question":"which?",
                        "isOther":true,"isSecret":false,"options":null
                    }]
                }
            }))
            .unwrap();
    }
    let view = f.session.snapshot().unwrap();
    let p = &view.pending_interactions;
    assert_eq!(p.len(), 4);
    assert_ne!(p[0].id, p[2].id);
    assert_ne!(p[0].tool_id, p[2].tool_id);
    assert_ne!(p[0].kind, p[2].kind);
    assert_eq!(p[1].kind, p[3].kind);
    assert_ne!(p[1].source, p[3].source);
    for (index, child, action) in [
        (0, "child-a", ApprovalAction::Command),
        (2, "child-b", ApprovalAction::WriteStdin),
    ] {
        let source = p[index].source.as_ref().unwrap();
        assert!(source.sub_agent);
        assert!(source.conversation_id.ends_with(&format!(":{child}")));
        assert_eq!(
            p[index + 1].source.as_ref().unwrap().conversation_id,
            source.conversation_id
        );
        assert_eq!(
            source.turn_id.as_deref(),
            Some(format!("turn-{child}").as_str())
        );
        let approval = source.approval.as_ref().unwrap();
        assert_eq!(approval.action, action);
        assert_eq!(
            approval.environment_id.as_deref(),
            Some(format!("env-{child}").as_str())
        );
    }
    assert_ne!(
        f.session.interactions[&p[0].id].id,
        f.session.interactions[&p[2].id].id
    );
}

#[test]
fn unrelated_activity_is_not_an_interrupt_target() {
    let mut f = CommandFixture::new("hold");
    f.start();
    assert!(f.session.work().unwrap().is_empty());
    f.session.codex_handle_record(json!({
        "method":"turn/started",
        "params":{"threadId":"unlinked","turn":{"id":"outside","items":[],"status":"inProgress","error":null}}
    })).unwrap();
    assert!(!f.session.sub_agents.contains("codex:unlinked"));
    let work = f.session.work().unwrap();
    assert!(work.is_empty());
    let targets = f.session.codex_interrupt_targets().collect::<Vec<_>>();
    assert!(targets.is_empty());
}

#[test]
fn only_the_final_answer_can_close_a_turn_with_labeled_replies() {
    let project = |phase: &str| {
        project_item(
            &json!({"type":"agentMessage","id":"reply","phase":phase,"text":"checking"}),
            "codex",
        )
        .unwrap()
    };
    assert!(!project("commentary").can_be_reply());
    assert!(!project("future-phase").can_be_reply());
    assert!(project("final_answer").can_be_reply());
}

#[test]
fn callbacks_on_one_item_keep_their_network_target_and_rpc_identity() {
    let mut f = CommandFixture::new("children-hold");
    f.start();
    f.wait_for_child_turns();
    for (i, child) in ["first.invalid", "second.invalid"].iter().enumerate() {
        f.session
            .codex_handle_record(json!({
                "id":format!("callback-{i}"),"method":"item/commandExecution/requestApproval",
                "params":{
                    "threadId":"child-a","turnId":"turn-child-a","itemId":"shared",
                    "approvalId":format!("00000000-0000-4000-8000-00000000000{i}"),
                    "startedAtMs":1000,"command":"read-reports","cwd":"/demo","kind":"command",
                    "networkApprovalContext":{"host":child,"protocol":"https"}
                }
            }))
            .unwrap();
    }
    let view = f.session.snapshot().unwrap();
    let p = &view.pending_interactions;
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].tool_id, p[1].tool_id);
    for (i, host) in ["first.invalid", "second.invalid"].iter().enumerate() {
        let target = p[i].source.as_ref().unwrap().approval.as_ref().unwrap();
        assert_eq!(target.network_host.as_deref(), Some(*host));
        assert_eq!(target.network_protocol.as_deref(), Some("https"));
        assert!(target.approval_id.is_some());
    }
    assert_ne!(p[0].kind, p[1].kind);
    assert_ne!(p[0].id, p[1].id);
    assert_ne!(
        f.session.interactions[&p[0].id].id,
        f.session.interactions[&p[1].id].id
    );
    let second = p[1].id.clone();
    f.session
        .codex_handle_record(json!({"method":"serverRequest/resolved",
        "params":{"threadId":"child-b","requestId":"callback-0"}}))
        .unwrap();
    assert_eq!(f.session.snapshot().unwrap().pending_interactions.len(), 2);
    f.session
        .codex_handle_record(json!({"method":"serverRequest/resolved",
        "params":{"threadId":"child-a","requestId":"callback-0"}}))
        .unwrap();
    let remaining = f.session.snapshot().unwrap();
    assert_eq!(remaining.pending_interactions.len(), 1);
    assert_eq!(remaining.pending_interactions[0].id, second);
}

#[test]
fn approvals_expose_extra_permissions_and_only_offer_supported_native_choices_in_order() {
    use crate::conversation::InteractionKind;
    let mut f = CommandFixture::new("children-hold");
    f.start();
    f.wait_for_child_turns();
    for (id, decisions) in [
        ("malformed", json!("accept")),
        ("unsupported", json!(["acceptForSession"])),
        (
            "valid",
            json!(["decline", "acceptForSession", "accept", "decline"]),
        ),
    ] {
        f.session.codex_handle_record(json!({
            "id":id,"method":"item/commandExecution/requestApproval",
            "params":{
                "threadId":"child-a","turnId":"turn-child-a","itemId":"cmd",
                "command":"sync","availableDecisions":decisions,
                "additionalPermissions":{"network":{"enabled":true},"fileSystem":{"write":["/tmp/extra"]}}
            }
        })).unwrap();
    }
    let view = f.session.snapshot().unwrap();
    assert_eq!(view.pending_interactions.len(), 1);
    let approval = &view.pending_interactions[0];
    let InteractionKind::Approval {
        detail, options, ..
    } = &approval.kind
    else {
        panic!("expected command approval")
    };
    assert!(detail.contains("network") && detail.contains("/tmp/extra"));
    assert_eq!(
        options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
        ["decline", "accept"]
    );
}

#[test]
fn directory_grants_cannot_be_accepted_by_one_shot_controls() {
    use crate::conversation::{ApprovalOptionKind, InteractionKind};
    let mut f = CommandFixture::new("children-hold");
    f.start();
    f.wait_for_child_turns();
    f.session.codex_handle_record(json!({
        "id":"grant","method":"item/fileChange/requestApproval",
        "params":{"threadId":"child-a","turnId":"turn-child-a","itemId":"write","grantRoot":"/project"}
    })).unwrap();
    let approval = &f.session.snapshot().unwrap().pending_interactions[0];
    let InteractionKind::Approval {
        title,
        detail,
        options,
        ..
    } = &approval.kind
    else {
        panic!("expected file approval")
    };
    assert!(title.contains("本次会话") && detail.contains("/project"));
    assert!(
        !options
            .iter()
            .any(|o| o.approval_kind == Some(ApprovalOptionKind::AllowOnce))
    );
    assert!(options.iter().any(|o| o.id == "accept"));
    assert!(
        options
            .iter()
            .any(|o| o.approval_kind == Some(ApprovalOptionKind::RejectOnce))
    );
}
