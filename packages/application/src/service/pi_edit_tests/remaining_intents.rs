use super::*;
use crate::service::intent_tests::enqueue;

#[test]
fn pi_compaction_intent_waits_for_an_in_flight_compaction() {
    let fixture = Fixture::new("compact-recovery", false);
    let service = fixture.open();
    let id = fixture.id("edit");
    assert!(snapshot(&service, id.clone()).follow_up.can_compact);
    let view = ClientViewId("compact".into());
    let compact = |id: String| Command::CompactConversation {
        runtime_id: "pi".into(),
        conversation_id: id,
        selection: None,
    };
    service.execute(view.clone(), compact(id.clone())).unwrap();
    fixture.wait("entered-compact");
    let can_request_while_compacting = snapshot(&service, id.clone()).follow_up.can_compact;
    let second = enqueue(&service, &view, compact(id.clone()));
    service
        .execute(view.clone(), Command::ReadComposerOwner)
        .unwrap();
    let pending = second.try_recv();
    fs::write(fixture.0.join("release-compact"), []).unwrap();
    assert!(
        matches!(pending, Err(mpsc::TryRecvError::Empty)),
        "the second compaction must wait for the first to finish"
    );
    assert!(matches!(
        second
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
            .response,
        Response::CompactConversation(_)
    ));
    assert!(can_request_while_compacting);

    // The compaction receipt only acknowledges dispatch. A later native rename
    // confirms Pi has read the preceding requests on the same connection.
    service
        .execute(
            view.clone(),
            Command::RenameConversation {
                runtime_id: "pi".into(),
                conversation_id: id,
                title: "After two compactions".into(),
            },
        )
        .unwrap();
    fixture.wait("name-written");
    assert_eq!(
        fixture
            .requests("edit")
            .iter()
            .filter(|request| request["type"] == "compact")
            .count(),
        2,
        "each compaction intent must send exactly one Pi request"
    );
    assert!(
        service
            .execute(view, compact(fixture.id("missing")))
            .is_err()
    );
    close_after_cleanup(&service);
}

#[test]
fn environment_stop_intent_waits_for_a_turn_using_the_environment() {
    let fixture = Fixture::new("queue-stop", false);
    let service = fixture.open();
    let view = ClientViewId("environment-control".into());
    let id = fixture.id("edit");
    snapshot(&service, id.clone());
    service.execute(view.clone(), prompt(id)).unwrap();
    fixture.wait("entered-first");
    let stop = enqueue(
        &service,
        &view,
        Command::ControlAgentRuntime {
            runtime_id: crate::config::LOCAL_RUNTIME_ID.into(),
            action: velune_application_api::RuntimeLifecycleAction::Stop,
        },
    );
    service.execute(view, Command::ReadComposerOwner).unwrap();
    let pending = stop.try_recv();
    fs::write(fixture.0.join("release"), []).unwrap();
    assert!(matches!(pending, Err(mpsc::TryRecvError::Empty)));
    let failure = stop
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .err()
        .expect("the built-in local environment cannot be stopped");
    assert_eq!(failure.class(), crate::FailureClass::Unsupported);
    close_after_cleanup(&service);
}

#[test]
fn pi_reply_intent_waits_for_cancel_before_rejecting_a_closed_question() {
    let fixture = Fixture::new("primary-controls", false);
    let service = fixture.open();
    let view = ClientViewId("stop-and-reply".into());
    let id = fixture.id("edit");
    let Command::UpsertRuntime { runtime } = fixture.upsert_command() else {
        unreachable!();
    };
    service
        .execute(
            view.clone(),
            Command::UpsertRuntimeWithExecution {
                runtime,
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Managed { remote_root: None },
                    ..Default::default()
                },
            },
        )
        .unwrap();
    let editing = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("primary-prompt-read");
    let mut question = None;
    assert!(velune_test_support::wait_until(
        Duration::from_secs(3),
        || {
            question = snapshot(&service, id.clone())
                .pending_interactions
                .into_iter()
                .next();
            question.is_some()
        }
    ));
    let question = question.unwrap();
    let velune_conversation::InteractionKind::UserInput { questions } = &question.kind else {
        panic!("native form question");
    };
    let stop = enqueue(
        &service,
        &view,
        Command::Cancel {
            runtime_id: "pi".into(),
            conversation_id: id.clone(),
        },
    );
    fixture.wait("primary-clear-read");
    assert!(fixture.0.join("primary-question-cancelled").exists());
    let reply = enqueue(
        &service,
        &view,
        Command::ReplyRuntimeInteraction {
            runtime_id: "pi".into(),
            conversation_id: id,
            interaction_id: question.id.clone(),
            reply: RuntimeInteractionReply::Answers {
                answers: vec![velune_conversation::InteractionAnswer {
                    question_id: questions[0].id.clone(),
                    values: vec!["yes".into()],
                }],
            },
        },
    );
    service.execute(view, Command::ReadComposerOwner).unwrap();
    let pending = reply.try_recv();
    fs::write(fixture.0.join("release-primary-clear"), []).unwrap();
    fixture.wait("primary-abort-read");
    fs::write(fixture.0.join("release-primary-abort"), []).unwrap();
    stop.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    fs::write(fixture.0.join("release-primary-fact"), []).unwrap();
    editing
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(matches!(pending, Err(mpsc::TryRecvError::Empty)));
    let failure = reply
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .err()
        .expect("the cancelled question cannot receive an answer");
    assert!(
        failure.message.contains("此审批已被处理或已失效"),
        "{failure}"
    );
    assert!(!fixture.0.join("primary-answered").exists());
    close_after_cleanup(&service);
}

fn prompt(conversation_id: String) -> Command {
    Command::SendTurn {
        submission_id: None,
        source_runtime_id: "pi".into(),
        target_runtime_id: "pi".into(),
        conversation_id,
        selection: None,
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: "first".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    }
}
