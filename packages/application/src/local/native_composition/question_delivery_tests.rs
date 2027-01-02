use super::*;

#[test]
fn question_external_queue_receipt_hides_card_and_deduplicates() {
    let mut fixture = Fixture::new("external-queue", Some("synthetic-current"));
    fixture.external_control(true);
    let snapshot = fixture.application.runtime.current_snapshot().unwrap();
    assert_eq!(
        snapshot.follow_up.interaction_replies[0].reason.as_deref(),
        Some("提交后由 Codex 执行")
    );
    let result = fixture.answer().unwrap();
    assert!(matches!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Queued { .. })
    ));
    assert!(!fixture.question_visible());
    assert!(fixture.answer().is_err());
    assert_eq!(fixture.count_requests("thread/queue/add"), 1);
    assert_eq!(fixture.count_requests("thread/resume"), 0);
    assert_eq!(fixture.count_requests("turn/start"), 0);
    assert!(matches!(
        fixture.application.runtime.session.active_state,
        ActiveState::History(_)
    ));
}

#[test]
fn question_external_queue_rejection_allows_retry_and_unknown_only_reconciles() {
    let mut rejected = Fixture::new("external-rejected", Some("synthetic-current"));
    rejected.external_control(true);
    fs::write(rejected.root.join("queue-reject"), []).unwrap();
    assert!(rejected.answer().is_err());
    assert!(rejected.question_visible());
    fs::remove_file(rejected.root.join("queue-reject")).unwrap();
    assert!(rejected.answer().is_ok());
    assert!(!rejected.question_visible());
    assert_eq!(rejected.count_requests("thread/queue/add"), 2);

    let mut unknown = Fixture::new("external-unknown", Some("synthetic-current"));
    unknown.external_control(true);
    fs::write(unknown.root.join("queue-unknown"), []).unwrap();
    assert!(unknown.answer().unwrap_err().delivery_unknown());
    assert!(unknown.question_visible());
    assert!(unknown.answer().unwrap_err().delivery_unknown());
    assert_eq!(unknown.count_requests("thread/queue/add"), 1);
    fs::write(unknown.root.join("queue-reveal"), []).unwrap();
    assert!(unknown.answer().is_ok());
    assert!(!unknown.question_visible());
    assert_eq!(unknown.count_requests("thread/queue/add"), 1);
    assert_eq!(unknown.count_requests("turn/start"), 0);
}

#[test]
fn question_external_without_queue_and_released_reject_without_opening() {
    let mut fixture = Fixture::new("external-read-only", Some("synthetic-current"));
    fixture.external_control(false);
    let snapshot = fixture.application.runtime.current_snapshot().unwrap();
    assert_eq!(
        snapshot.follow_up.interaction_replies[0].reason.as_deref(),
        Some("Codex 正在控制此会话；草稿已保留，释放后可继续")
    );
    assert!(fixture.answer().is_err());
    assert!(fixture.question_visible());
    assert_eq!(fixture.count_requests("thread/resume"), 0);
    assert_eq!(fixture.count_requests("turn/start"), 0);

    let mut released = Fixture::new("released", Some("synthetic-current"));
    let core = &mut released.application.runtime;
    core.fixture_released_handoff();
    assert!(released.answer().is_err());
    assert!(released.question_visible());
    assert_eq!(released.count_requests("thread/resume"), 0);
    assert_eq!(released.count_requests("turn/start"), 0);
}

#[test]
fn question_during_compaction_queues_without_starting_turn() {
    let mut fixture = Fixture::new("compacting", Some("synthetic-current"));
    fixture.application.runtime.session.compacting = true;
    let result = fixture.answer().unwrap();
    assert!(matches!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Queued { .. })
    ));
    assert!(!fixture.question_visible());
    assert_eq!(fixture.count_requests("turn/start"), 0);
    fixture.application.runtime.session.compacting = false;
}

#[test]
fn question_while_steering_unavailable_queues_without_second_insert() {
    use super::super::super::execution_workers::ExecutionCommandKind;
    let mut fixture = Fixture::new("running-busy", Some("synthetic-current"));
    fixture.start_running();
    fs::write(fixture.root.join("hold-steer"), []).unwrap();
    let core = &mut fixture.application.runtime;
    let (result, ticket) = core.dispatch_internal_execution(ExecutionCommandKind::Steer, |core| {
        core.steer_turn(
            &crate::ComposedTurn {
                text: "First insertion".into(),
                effort: None,
                permission_mode: None,
                attachments: vec![],
                ignore_daily_limit: false,
            },
            None,
            None,
        )
    });
    assert!(result.is_ok());
    assert!(ticket.is_some());
    let head = core.submission_context().unwrap();
    assert!(core.session.turn_running());
    let admission = CoreRuntime::submission_admission(&core.session, &head);
    assert!(admission.offer_queue);
    assert!(!admission.can_steer);
    let result = fixture.answer().unwrap();
    assert!(matches!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Queued { .. })
    ));
    assert!(!fixture.question_visible());
    assert!(fixture.count_requests("turn/steer") <= 1);
    assert_eq!(fixture.count_requests("turn/start"), 1);
}

#[test]
fn question_during_running_turn_steers_current_execution_once() {
    let mut fixture = Fixture::new("running-steer", Some("synthetic-current"));
    fixture.start_running();
    let before = fixture.count_requests("turn/start");
    assert!(fixture.answer().is_ok());
    for _ in 0..100 {
        fixture.application.runtime.advance().unwrap();
        if !fixture.question_visible() && fixture.count_requests("turn/steer") == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(fixture.count_requests("turn/steer"), 1);
    assert_eq!(fixture.count_requests("turn/start"), before);
    assert!(!fixture.question_visible());
}

#[test]
fn question_reply_steers_after_runtime_switch() {
    use crate::config::{ConversationCutoff, ConversationImport, ConversationLink};
    let mut fixture = Fixture::new("switched-runtime", Some("synthetic-current"));
    fixture.start_running();
    let core = &mut fixture.application.runtime;
    let tail = core.session.projected().unwrap().clone();
    let mut previous_runtime = core.runtime_instances[0].clone();
    previous_runtime.id = "previous".into();
    core.runtime_instances.push(previous_runtime);
    let mut origin = tail.clone();
    origin.conversation.id = "previous:origin".into();
    origin.conversation.runtime_id = "previous".into();
    origin.context_runtime_id = "previous".into();
    origin.pending_interactions.clear();
    origin.messages.truncate(1);
    let mut source = core.segment_reference(&origin).unwrap();
    source.cutoff = Some(ConversationCutoff {
        message_count: origin.messages.len() as u64,
        prefix_digest: super::super::super::continuation::prefix_digest(&origin.messages).unwrap(),
    });
    let mut target = core.segment_reference(&tail).unwrap();
    target.imported = Some(ConversationImport {
        prefix: ConversationCutoff {
            message_count: 0,
            prefix_digest: super::super::super::continuation::prefix_digest(&[]).unwrap(),
        },
        summary_work_id: None,
    });
    let link = ConversationLink {
        id: origin.conversation.id.clone(),
        segments: vec![source, target],
    };
    let (_, projection) = core
        .read_link_with(&link, |segment| {
            if segment.runtime_instance_id == "previous" {
                Ok(origin.clone().into())
            } else {
                Ok(tail.clone().into())
            }
        })
        .unwrap();
    core.conversation_links.push(link);
    core.session.logical_projection = Some(projection);
    let head = core.submission_context().unwrap();
    assert_eq!(head.conversation.runtime_id, "previous");
    assert_eq!(head.context_runtime_id, "codex");
    assert!(fixture.answer().is_ok());
    for _ in 0..100 {
        fixture.application.runtime.advance().unwrap();
        if fixture.count_requests("turn/steer") == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(fixture.count_requests("turn/steer"), 1);
    assert_eq!(fixture.count_requests("turn/start"), 1);
    assert!(!fixture.question_visible());
}

#[test]
fn question_steer_rejected_after_turn_ends_remains_queued() {
    for marker in ["end-before-steer", "end-after-steer"] {
        let mut fixture = Fixture::new(marker, Some("synthetic-current"));
        fixture.start_running();
        fs::write(fixture.root.join(marker), []).unwrap();
        assert!(fixture.answer().is_ok());
        for _ in 0..200 {
            fixture.application.runtime.advance().unwrap();
            if fixture.count_requests("turn/start") == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(fixture.count_requests("turn/steer"), 1);
        assert_eq!(fixture.count_requests("turn/start"), 2);
        let message = fixture
            .requests()
            .into_iter()
            .rfind(|request| request["method"] == "turn/start")
            .unwrap();
        assert!(
            message["params"]["input"]
                .to_string()
                .contains("Synthetic answer")
        );
    }
}
