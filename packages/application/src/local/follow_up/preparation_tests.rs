use super::*;
use velune_agent_runtime::probe::ProbeCancellation;
mod actions;
mod replacement;
mod withdrawal;

struct Fixture {
    root: PathBuf,
    application: crate::Application,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "velune-queued-preparation-{}",
            crate::new_record_key()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut application = crate::Application::open(crate::Options {
            home_directory: root.clone(),
            resources_directory: root.clone(),
        })
        .unwrap();
        application.runtime.runtime_instances = vec![RuntimeInstance {
            id: "source".into(),
            enabled: true,
            name: "Synthetic".into(),
            type_id: RuntimeKind::Pi,
            gateway_id: String::new(),
            settings: Default::default(),
        }];
        let snapshot: crate::conversation::ConversationSnapshot=serde_json::from_value(json!({"revision":1,"conversation":{"id":"source:one","runtimeId":"source","title":{"source":"untitled"}},"contextRuntimeId":"source","resourceId":null,"modelRecordKey":null,"runState":"idle","messages":[],"transcriptTurns":[],"transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],"actions":{"canSend":true,"canCancel":false,"canSwitch":true}})).unwrap();
        application.runtime.session.set_history(snapshot);
        let request = TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            source_runtime_id: "source".into(),
            conversation_id: "source:one".into(),
            runtime_id: "target".into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "first".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
            },
        };
        let queue = &mut application.runtime.session.send_queue;
        queue
            .turns
            .push_back(QueuedTurn::new("head".into(), request.clone()));
        let mut tail = request;
        tail.turn.text = "tail".into();
        queue.turns.push_back(QueuedTurn::new("tail".into(), tail));
        queue.preparation = Some(ContextPreparationGate {
            work_id: "work-1".into(),
            queued_message_id: "head".into(),
            target_runtime_id: "target".into(),
            state: PreparationState::Running,
            dispatching: false,
            request_bound: false,
            failure: None,
        });
        Self { root, application }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.application.close_stopping_work();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn withdraw_command(expected_revision: u64) -> crate::Command {
    crate::Command::EditSendQueue {
        submission_id: None,
        runtime_id: "source".into(),
        conversation_id: "source:one".into(),
        operation: SendQueueOperation::Withdraw {
            id: "head".into(),
            expected_revision,
        },
    }
}

#[test]
fn submission_receipt_survives_missing_presentation_after_queue_acceptance() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let mut request = core.queued_handoff_turn("source:one", "head").unwrap();
    request.submission_id = Some("accepted-without-presentation".into());
    let queue_id = core.queue_after_work(request, None);
    core.session.active_state = ActiveState::default();
    let result = core
        .accepted_submission_result(crate::SubmissionReceipt::Queued {
            queue_id: queue_id.clone(),
        })
        .unwrap();
    assert!(result.snapshot.is_none());
    assert_eq!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Queued { queue_id })
    );
    assert_eq!(core.session.send_queue.turns.len(), 3);
}

#[test]
fn submission_tracking_does_not_change_prepared_turn_identity_or_input() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let original = core.queued_handoff_turn("source:one", "head").unwrap();
    let mut tracked = original.clone();
    tracked.submission_id = Some("new-transport-attempt".into());
    assert!(same_turn(&original, &tracked));
    assert_eq!(
        serde_json::to_value(&original.turn).unwrap(),
        serde_json::to_value(&tracked.turn).unwrap()
    );
    assert_eq!(original.selection, tracked.selection);
    core.sync_queued_preparation("work-1", PreparationState::Ready);
    core.take_prepared_queue_turn("work-1", &mut tracked, Some("head"))
        .unwrap();
}

#[test]
fn preparation_gate_keeps_native_idle_and_admits_queue_without_dispatching_or_paid_text_retry() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let native = core.native_snapshot().unwrap();
    let admission = CoreRuntime::submission_admission(
        &core.session,
        &ConversationHead::from_native_state(&native),
    );
    assert!(
        admission.send.is_err()
            && admission.accept_queue.is_ok()
            && admission.offer_queue
            && !admission.can_steer
    );
    core.send_next_queued();
    assert_eq!(core.session.send_queue.turns.len(), 2);
    core.send_queue(
        "source:one",
        SendQueueOperation::Edit {
            id: "head".into(),
            text: "edited before binding".into(),
        },
    )
    .unwrap();
    assert_eq!(
        core.session
            .send_queue
            .preparation
            .as_ref()
            .unwrap()
            .work_id,
        "work-1"
    );
    assert_eq!(
        core.session.send_queue.turns[0].request.turn.text,
        "edited before binding"
    );
    assert!(
        core.require_queued_handoff_retry("source:one", "head")
            .is_err(),
        "active work cannot replace its cancellation handle"
    );
    core.sync_queued_preparation("work-1", PreparationState::Ready);
    assert!(core.queued_prepared_candidate("work-1").is_some());
    assert!(
        core.queued_prepared_candidate("work-1").is_none(),
        "only one prepared dispatch may be outstanding"
    );
    assert!(
        core.send_queue(
            "source:one",
            SendQueueOperation::Edit {
                id: "head".into(),
                text: "must not send this late edit".into()
            }
        )
        .is_err()
    );
    core.pause_queued_preparation("work-1");
    assert!(
        core.send_queue(
            "source:one",
            SendQueueOperation::Edit {
                id: "head".into(),
                text: "bound input stays locked".into()
            }
        )
        .is_err()
    );
    core.unbind_queued_preparation("work-1");
    core.send_queue(
        "source:one",
        SendQueueOperation::Edit {
            id: "head".into(),
            text: "safe pre-target retry edit".into(),
        },
    )
    .unwrap();
    assert_eq!(core.native_snapshot().unwrap().run_state, RunState::Idle);
}
#[test]
fn stale_queue_operations_leave_items_and_preparation_untouched() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let before: Vec<_> = core
        .session
        .send_queue
        .turns
        .iter()
        .map(QueuedTurn::public)
        .collect();
    for operation in [
        SendQueueOperation::Remove {
            id: "head".into(),
            expected_revision: Some(0),
        },
        SendQueueOperation::Move {
            id: "tail".into(),
            index: 0,
            expected_revision: Some(0),
        },
        SendQueueOperation::Steer {
            id: "head".into(),
            expected_revision: Some(0),
        },
    ] {
        let result = core.send_queue("source:one", operation);
        assert!(matches!(result, Err(RuntimeError::Contract(failure))
            if failure.code == "queued_message_changed"));
        assert_eq!(
            core.session
                .send_queue
                .turns
                .iter()
                .map(QueuedTurn::public)
                .collect::<Vec<_>>(),
            before
        );
        assert_eq!(
            core.queued_preparation_state("work-1"),
            Some(PreparationState::Running)
        );
    }
}

#[test]
fn versioned_queue_move_changes_position_without_revising_the_input() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    core.session.send_queue.preparation = None;
    core.session.send_queue.paused = Some(QueuePause::TurnStopped);
    let tail = core.session.send_queue.turns[1].public();
    core.send_queue(
        "source:one",
        SendQueueOperation::Move {
            id: tail.id.clone(),
            index: 0,
            expected_revision: tail.edit_context.as_ref().map(|context| context.revision),
        },
    )
    .unwrap();
    assert_eq!(core.session.send_queue.turns[0].public(), tail);
}

#[test]
fn removing_or_reordering_the_owned_head_revokes_only_that_gate_and_late_worker_cannot_send() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    assert!(
        core.send_queue(
            "source:one",
            SendQueueOperation::Move {
                id: "missing".into(),
                index: 0,
                expected_revision: None
            }
        )
        .is_err()
    );
    assert_eq!(
        core.queued_preparation_state("work-1"),
        Some(PreparationState::Running)
    );
    core.send_queue(
        "source:one",
        SendQueueOperation::Move {
            id: "tail".into(),
            index: 1,
            expected_revision: Some(1),
        },
    )
    .unwrap();
    assert_eq!(
        core.queued_preparation_state("work-1"),
        Some(PreparationState::Running)
    );
    let mut request = core.queued_handoff_turn("source:one", "head").unwrap();
    core.send_queue(
        "source:one",
        SendQueueOperation::Remove {
            id: "head".into(),
            expected_revision: Some(1),
        },
    )
    .unwrap();
    assert_eq!(core.session.send_queue.turns.front().unwrap().id, "tail");
    assert!(core.session.send_queue.paused.is_some());
    assert!(
        core.take_prepared_queue_turn("work-1", &mut request, Some("head"))
            .is_err(),
        "removed queued work cannot use the legacy direct-send path"
    );
}
#[test]
fn failed_or_cancelled_work_keeps_head_and_tail_and_session_owner_survives_view_changes() {
    for state in [PreparationState::Failed, PreparationState::Cancelled] {
        let mut fixture = Fixture::new();
        let core = &mut fixture.application.runtime;
        core.sync_queued_preparation("work-1", state);
        assert!(core.session.send_queue.paused.is_some());
        assert_eq!(core.session.send_queue.turns.len(), 2);
        core.require_queued_handoff_retry("source:one", "head")
            .unwrap();
        assert!(
            core.session.pinned(),
            "pending input is owned by core, independently of its windows"
        );
        let owned = std::mem::take(&mut core.session);
        core.parked.push(owned);
        assert_eq!(
            core.queued_handoff_turn("source:one", "head")
                .unwrap()
                .turn
                .text,
            "first"
        );
        assert_eq!(core.queued_preparation_state("work-1"), Some(state));
    }
}

#[test]
fn c14_automatic_send_has_its_own_cancellation_scope() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    core.begin_execution_command(execution_workers::ExecutionCommandKind::Send)
        .unwrap();
    let flag = ProbeCancellation::default();
    core.submission_cancellation = Some(("source:one".into(), flag.clone()));
    let (result, _, _) = core.dispatch_send(|core| {
        flag.cancel();
        core.check_submission_cancelled("source:one")
    });
    assert!(
        result.is_ok(),
        "cancelling the outer send must leave the queue attempt active"
    );
    assert!(core.check_submission_cancelled("source:one").is_err());
}

fn install_imported_pi_link(core: &mut CoreRuntime) {
    install_imported_link(core, RuntimeKind::Pi);
}

fn install_imported_link(core: &mut CoreRuntime, kind: RuntimeKind) {
    let mut runtime = core.runtime_instances[0].clone();
    runtime.id = "target".into();
    runtime.type_id = kind;
    core.runtime_instances[0].type_id = RuntimeKind::Codex166;
    core.runtime_instances.push(runtime);

    let origin = core.session.projected().unwrap().conversation.clone();
    let mut target = core.session.projected().unwrap().clone();
    target.conversation.id = "target:imported".into();
    target.conversation.runtime_id = "target".into();
    target.context_runtime_id = "target".into();
    let link: crate::config::ConversationLink = serde_json::from_value(json!({
        "id": origin.id,
        "segments": [
            {
                "runtimeInstanceId": "source", "runtimeTypeId": RuntimeKind::Codex166,
                "nativeConversationId": origin.id, "deleted": false
            },
            {
                "runtimeInstanceId": "target", "runtimeTypeId": kind,
                "nativeConversationId": target.conversation.id, "deleted": false,
                "imported": { "summaryWorkId": "work-1", "prefix": {
                    "messageCount": 0, "prefixDigest": continuation::prefix_digest(&[]).unwrap()
                }}
            }
        ]
    }))
    .unwrap();
    core.conversation_links.push(link.clone());
    core.present_history(
        target,
        Some(continuation::LogicalProjection {
            gaps: Default::default(),
            link,
            origin,
            prefix: vec![],
            retained_reply_ids: vec![],
            work_notification_ids: vec![],
            executions: Default::default(),
            sealed_sources: Default::default(),
            retention: Default::default(),
        }),
    );
}

fn awaiting_handoff(core: &mut CoreRuntime) -> ExecutionTicket {
    let ticket = send_ticket(core);
    let queue = &mut core.session.send_queue;
    queue.turns[0].delivery = QueueDelivery::Awaiting {
        operation_id: "original-attempt".into(),
        ticket,
        preparation: queue.preparation.take(),
    };
    ticket
}

fn send_ticket(core: &mut CoreRuntime) -> ExecutionTicket {
    let (_, ticket, _) = core.dispatch_send(|core| {
        let ticket = core
            .execution_control_ticket(execution_workers::ExecutionCommandKind::Send)?
            .expect("send scope");
        core.mark_execution_started(ticket);
        Ok(())
    });
    ticket.expect("started the prepared send")
}

fn c14_prepared_ticket(kind: RuntimeKind, reload_source: bool, cancel: bool) {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let origin = core.session.key;
    let mut other = core.session.projected().unwrap().clone();
    other.conversation.id = "source:other".into();
    let mut other_head = core.session.send_queue.turns[0].clone();
    other_head.request.conversation_id = other.conversation.id.clone();
    other_head.request.turn.text = "belongs to other view".into();

    let ticket = if cancel {
        install_imported_link(core, kind);
        awaiting_handoff(core)
    } else {
        // The handoff can start before the imported projection is installed.
        let ticket = awaiting_handoff(core);
        install_imported_link(core, kind);
        ticket
    };
    if reload_source {
        core.refresh_runtime_sessions(&BTreeSet::from(["source".into()]), &BTreeSet::new())
            .unwrap();
        assert!(core.session.projected().is_none());
    }
    core.focus_new();
    core.session.set_history(other);
    core.session.send_queue.turns.push_back(other_head);
    let selected = core.session.key;
    let different_ticket = send_ticket(core);
    core.settle_prepared_queue_submission(different_ticket, Ok(()));
    assert_eq!(
        core.session.send_queue.turns[0].request.turn.text,
        "belongs to other view"
    );

    // Cancelling while acceptance is outstanding pauses only the original queue.
    if cancel {
        core.pause_queued_conversation("source:one");
        assert!(core.session.send_queue.paused.is_none());
    }
    let result = RuntimeError::invalid("target rejected the prompt");
    assert!(
        core.settle_prepared_queue_submission(ticket, Err(&result))
            .is_none()
    );
    assert!(core.session.key == selected);
    assert_eq!(
        core.session.send_queue.turns[0].request.turn.text,
        "belongs to other view"
    );

    assert!(core.focus_existing("source:one"));
    assert!(core.session.key == origin);
    let queue = &core.session.send_queue;
    assert!(queue.paused.is_some());
    assert!(matches!(
        queue.turns[0].delivery,
        QueueDelivery::NotAccepted { .. }
    ));
    assert_eq!(queue.turns[0].request.turn.text, "first");
    assert_eq!(queue.turns[1].request.turn.text, "tail");
    assert!(
        queue.preparation.is_none(),
        "committed import must not be prepared twice"
    );
}

fn c14_cancellation_matches_accepted_execution(kind: RuntimeKind) {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    install_imported_link(core, kind);
    let mut target = core.session.projected().unwrap().clone();
    target.run_state = RunState::Running;
    target.actions.can_cancel = true;
    target
        .executions
        .begin(crate::conversation::ExecutionKind::UserTurn, false);
    core.session.set_history(target);
    let ticket = awaiting_handoff(core);
    core.cancel_accepted_queued_handoff("source:one", "target", None)
        .unwrap();
    let execution = core
        .settle_prepared_queue_submission(ticket, Ok(()))
        .expect("accepted ticket must identify its target execution");
    assert_eq!(core.session.send_queue.turns[0].id, "tail");
    let error = core
        .cancel_accepted_queued_handoff("source:one", "target", Some(&execution))
        .expect_err("the exact accepted execution reaches native stop");
    // The retained projection permits cancellation but has no native process in this fixture.
    assert!(error.to_string().contains("会话执行尚未准备"), "{error}");

    let mut next = core.session.projected().unwrap().clone();
    next.executions
        .begin(crate::conversation::ExecutionKind::UserTurn, false);
    let newer = next
        .executions
        .current
        .as_ref()
        .unwrap()
        .execution_id
        .clone();
    core.session.set_history(next);
    core.cancel_accepted_queued_handoff("source:one", "target", Some(&execution))
        .unwrap();
    core.cancel_accepted_queued_handoff("source:other", "target", Some(&newer))
        .unwrap();
}

#[test]
fn c14_cancelled_preparation_cannot_be_rearmed_by_a_late_result() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let origin = core.session.key;
    let mut other = core.session.projected().unwrap().clone();
    other.conversation.id = "source:other".into();
    // Keep the preparation parked while another view owns the current session.
    core.focus_new();
    core.session.set_history(other);
    let selected = core.session.key;
    core.focus_key(origin);
    assert!(core.cancel_queued_preparation());
    core.focus_key(selected);
    core.sync_queued_preparation("work-1", PreparationState::Ready);
    assert!(core.session.key == selected);
    assert_eq!(
        core.queued_preparation_state("work-1"),
        Some(PreparationState::Cancelled)
    );
    assert!(core.queued_prepared_candidate("work-1").is_none());
    assert!(core.focus_existing("source:one"));
    assert_eq!(
        core.session.send_queue.paused,
        Some(QueuePause::TurnStopped)
    );
    assert_eq!(core.session.send_queue.turns[0].id, "head");
    assert_eq!(core.session.send_queue.turns[1].id, "tail");
}

#[test]
fn c14_codex_prepared_ticket_survives_view_and_source_changes() {
    for reload in [false, true] {
        c14_prepared_ticket(RuntimeKind::Codex166, reload, true);
    }
    c14_cancellation_matches_accepted_execution(RuntimeKind::Codex166);
}

#[test]
fn c14_pi_prepared_ticket_survives_view_and_source_changes() {
    for reload in [false, true] {
        c14_prepared_ticket(RuntimeKind::Pi, reload, true);
    }
    c14_prepared_ticket(RuntimeKind::Pi, true, false);
    c14_cancellation_matches_accepted_execution(RuntimeKind::Pi);
}

#[test]
fn discarding_unknown_prepared_send_keeps_the_tail_stopped() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let ticket = awaiting_handoff(core);
    install_imported_pi_link(core);
    core.pause_queued_conversation("source:one");
    core.settle_prepared_queue_submission(
        ticket,
        Err(&RuntimeError::operation_indeterminate(
            "target disconnected",
        )),
    );
    assert_eq!(
        core.current_snapshot().unwrap().follow_up.paused,
        Some(QueuePause::DeliveryUnknown)
    );
    assert!(core.session.send_queue.preparation.is_none());
    let response = core
        .send_queue(
            "source:one",
            SendQueueOperation::DiscardUnknown {
                id: "head".into(),
                operation_id: "original-attempt".into(),
            },
        )
        .unwrap();
    let follow_up = response.snapshot.unwrap().follow_up;
    assert_eq!(follow_up.paused, Some(QueuePause::TurnStopped));
    assert_eq!(follow_up.queue.len(), 1);
    assert_eq!(follow_up.queue[0].text, "tail");
}

#[test]
fn queued_question_reappears_on_rejection_or_withdrawal_and_resolves_on_delivery() {
    use crate::conversation::{AsyncQuestionDelivery, InteractionKind, RuntimeInteraction};
    for result in ["rejected", "withdrawn", "accepted"] {
        let mut fixture = Fixture::new();
        let core = &mut fixture.application.runtime;
        let mut request = core.session.send_queue.turns[0].request.clone();
        request.question_id = Some("question".into());
        let conversation_id = request.conversation_id.clone();
        let question = RuntimeInteraction {
            id: "question".into(),
            tool_id: None,
            source: None,
            kind: InteractionKind::AsyncUserInput {
                questions: vec![],
                delivery: AsyncQuestionDelivery::ConversationInput,
            },
        };
        let queue_id = core.queue_after_work(request, None);
        assert!(!core.interaction_is_visible(&conversation_id, &question));
        match result {
            "rejected" => core.settle_queued_delivery(
                &queue_id,
                None,
                Err(&RuntimeError::invalid("synthetic rejection")),
            ),
            "withdrawn" => {
                let index = core.session.send_queue.position(&queue_id).unwrap();
                core.session.send_queue.turns.remove(index);
            }
            _ => core.settle_queued_delivery(&queue_id, None, Ok(())),
        }
        assert_eq!(
            core.interaction_is_visible(&conversation_id, &question),
            result != "accepted"
        );
        assert!(
            core.session
                .send_queue
                .turns
                .iter()
                .all(|turn| turn.id != queue_id)
        );
    }
}

#[test]
fn native_queue_not_written_releases_the_original_head_without_reordering() {
    use velune_agent_runtime::native::ClaudeLaterState;
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    core.session.send_queue.preparation = None;
    core.session.send_queue.turns[0].delivery = QueueDelivery::Native {
        operation_id: "native-attempt".into(),
        state: ClaudeLaterState::Unknown,
    };
    core.apply_native_later_fact("native-attempt", ClaudeLaterState::Unknown)
        .unwrap();
    assert!(core.session.send_queue.delivery_locked());
    core.apply_native_later_fact("native-attempt", ClaudeLaterState::NotWritten)
        .unwrap();
    let queue = &core.session.send_queue;
    assert_eq!(
        queue
            .turns
            .iter()
            .map(|turn| turn.id.as_str())
            .collect::<Vec<_>>(),
        ["head", "tail"]
    );
    assert!(matches!(queue.turns[0].delivery, QueueDelivery::Ready));
    assert!(!queue.delivery_locked());
    assert_eq!(queue.turns[0].request.turn.text, "first");
}

#[test]
fn native_queue_replayed_cancellation_keeps_queue_paused() {
    use velune_agent_runtime::native::ClaudeLaterState;
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    core.session.send_queue.preparation = None;
    core.session.send_queue.paused = Some(QueuePause::DeliveryUnknown);
    core.session.send_queue.turns[0].delivery = QueueDelivery::Native {
        operation_id: "native-attempt".into(),
        state: ClaudeLaterState::Unknown,
    };
    core.apply_native_later_fact("native-attempt", ClaudeLaterState::Cancelled)
        .unwrap();
    let queue = &core.session.send_queue;
    assert_eq!(queue.paused, Some(QueuePause::TurnStopped));
    assert!(matches!(queue.turns[0].delivery, QueueDelivery::Ready));
    assert_eq!(queue.turns.len(), 2);
}

#[test]
fn native_queue_question_is_resolved_only_when_consumed() {
    use crate::conversation::{AsyncQuestionDelivery, InteractionKind, RuntimeInteraction};
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    core.session.send_queue.preparation = None;
    let question = RuntimeInteraction {
        id: "question".into(),
        tool_id: None,
        source: None,
        kind: InteractionKind::AsyncUserInput {
            questions: vec![],
            delivery: AsyncQuestionDelivery::ConversationInput,
        },
    };
    let head = &mut core.session.send_queue.turns[0];
    head.request.question_id = Some(question.id.clone());
    let conversation = head.request.conversation_id.clone();
    head.delivery = QueueDelivery::Native {
        operation_id: "native-attempt".into(),
        state: ClaudeLaterState::Queued,
    };
    assert!(!core.interaction_is_visible(&conversation, &question));
    core.apply_native_later_fact("native-attempt", ClaudeLaterState::Unknown)
        .unwrap();
    assert!(core.interaction_is_visible(&conversation, &question));
    assert!(core.question_delivery_unknown(&conversation, &question.id));
    core.apply_native_later_fact("native-attempt", ClaudeLaterState::Started)
        .unwrap();
    assert!(!core.question_delivery_unknown(&conversation, &question.id));
    assert!(!core.interaction_is_visible(&conversation, &question));
}
