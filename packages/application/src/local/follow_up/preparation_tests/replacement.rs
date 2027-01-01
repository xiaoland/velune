use super::*;

#[test]
fn replacing_queue_input_keeps_slot_and_pause_and_rejects_stale_or_invalid_edits() {
    let mut fixture = Fixture::new();
    let retained = fixture.root.join("retained.txt");
    let added = fixture.root.join("new.txt");
    std::fs::write(&retained, "retained attachment").unwrap();
    std::fs::write(&added, "new attachment").unwrap();
    let retained = retained.to_string_lossy().into_owned();
    let added = added.to_string_lossy().into_owned();
    let core = &mut fixture.application.runtime;
    core.runtime_instances.push(RuntimeInstance {
        id: "codex".into(),
        enabled: true,
        name: "Synthetic Codex".into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: String::new(),
        settings: Default::default(),
    });
    let queue = &mut core.session.send_queue;
    queue.paused = Some(QueuePause::TurnStopped);
    let head = queue.turns[0].public();
    let tail = &mut queue.turns[1].request;
    tail.submission_id = Some("original submission".into());
    tail.turn.attachments = vec!["/synthetic/removed.txt".into(), retained.clone()];
    let model = ModelSelection::Native {
        provider_id: None,
        model_id: "synthetic-model".into(),
    };
    let replace =
        |expected_revision, retained_attachments, path: String| SendQueueOperation::Replace {
            id: "tail".into(),
            expected_revision,
            target_runtime_id: "codex".into(),
            selection: Some(model.clone()),
            retained_attachments,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "edited tail".into(),
                attachments: vec![path],
                effort: Some("high".into()),
                permission_mode: Some("read-only".into()),
            },
        };
    let tail_before = core.session.send_queue.turns[1].public();
    for invalid in [
        replace(1, vec![1, 1], added.clone()),
        replace(1, vec![2], added.clone()),
        replace(1, vec![1], "relative.txt".into()),
    ] {
        assert!(core.send_queue("source:one", invalid).is_err());
        assert_eq!(core.session.send_queue.turns[1].public(), tail_before);
    }
    let snapshot = core
        .send_queue_submission(
            "source:one",
            replace(1, vec![1], added.clone()),
            Some("edit transport only".into()),
            None,
        )
        .unwrap()
        .snapshot
        .unwrap();
    let queue = &snapshot.follow_up.queue;
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0].id, head.id);
    assert_eq!(queue[0].text, head.text);
    assert_eq!(queue[0].edit_context, head.edit_context);
    assert!(!queue[0].actions.steer.enabled);
    assert_eq!(queue[1].id, "tail");
    assert_eq!(
        queue[1].submission_id.as_deref(),
        Some("original submission")
    );
    assert_eq!(queue[1].text, "edited tail");
    assert_eq!(queue[1].attachments, [retained, added.clone()]);
    assert_eq!(
        queue[1].edit_context,
        Some(QueuedMessageEditContext {
            revision: 2,
            runtime_id: "codex".into(),
            selection: Some(model.clone()),
            effort: Some("high".into()),
            permission_mode: Some("read-only".into()),
        })
    );
    assert_eq!(snapshot.follow_up.paused, Some(QueuePause::TurnStopped));
    assert_eq!(
        snapshot.follow_up.waiting,
        Some(QueueWait::ContextPreparation)
    );
    assert_eq!(
        core.session.send_queue.turns[1].request.source_runtime_id,
        "source"
    );

    core.send_queue(
        "source:one",
        SendQueueOperation::Edit {
            id: "tail".into(),
            text: "legacy change".into(),
        },
    )
    .unwrap();
    let stale = core.send_queue("source:one", replace(2, vec![0], added.clone()));
    assert!(
        matches!(stale, Err(RuntimeError::Contract(failure)) if failure.code == "queued_message_changed")
    );
    let tail = &core.session.send_queue.turns[1];
    assert_eq!(tail.edit_revision, 3);
    assert_eq!(tail.request.turn.text, "legacy change");
    let request = tail.request.clone();
    core.send_queue(
        "source:one",
        SendQueueOperation::Remove {
            id: "tail".into(),
            expected_revision: None,
        },
    )
    .unwrap();
    let new_id = core.queue_after_work(request, None);
    assert_ne!(new_id, "tail");
    assert!(
        core.send_queue("source:one", replace(3, vec![0], added))
            .is_err()
    );
    assert_eq!(core.session.send_queue.turns[1].id, new_id);
}

#[cfg(unix)]
#[test]
fn replacing_local_queue_target_with_an_imported_cohub_agent_uses_the_add_target() {
    let mut fixture = Fixture::new();
    let node = fixture.root.join("cohub-python-node");
    std::fs::write(&node, velune_test_support::COHUB_PYTHON_NODE).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        fixture.root.join("cohub_history.mjs"),
        include_str!("../../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let core = &mut fixture.application.runtime;
    let mut account = RuntimeInstance {
        id: "cloud".into(),
        enabled: true,
        name: "Cohub".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: String::new(),
        settings: BTreeMap::from([
            ("binary".into(), "/usr/bin/false".into()),
            ("nodeBinary".into(), node.to_string_lossy().into_owned()),
            (
                "agentDir".into(),
                fixture.root.to_string_lossy().into_owned(),
            ),
        ]),
    };
    velune_application_api::set_imported_cohub_agents(
        &mut account.settings,
        &[velune_application_api::ImportedCohubAgent {
            harness: "claude".into(),
            runtime_id: "rt-9".into(),
            enabled: true,
            place: String::new(),
        }],
    );
    core.runtime_instances.push(account.clone());
    core.read_cohub_projects(&account, false).unwrap();
    let selection = crate::ModelSelection::Native {
        provider_id: None,
        model_id: "matrix-model".into(),
    };
    let result = core.send_queue(
        "source:one",
        SendQueueOperation::Replace {
            id: "tail".into(),
            expected_revision: 1,
            target_runtime_id: "cloud#claude@rt-9".into(),
            selection: Some(selection.clone()),
            retained_attachments: Vec::new(),
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "edited tail".into(),
                attachments: Vec::new(),
                effort: None,
                permission_mode: None,
            },
        },
    );
    assert!(result.is_ok(), "replace failed: {:?}", result.err());
    let replaced = &core.session.send_queue.turns[1];
    assert_eq!(replaced.id, "tail");
    assert_eq!(replaced.request.runtime_id, "cloud#claude@rt-9");
    assert_eq!(replaced.request.selection, Some(selection));
    assert_eq!(replaced.request.turn.effort, None);
}

#[test]
#[cfg(unix)]
fn queued_effort_stays_implicit_until_dispatch() {
    use crate::local::execution::gateway_execution_tests::{provider, save};
    use velune_application_api::{RuntimeComposerChoices, TurnChoice};

    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    core.runtime_instances[0].gateway_id = "default".into();
    let mut draft = provider("reasoning", "http://127.0.0.1:1/v1");
    draft.models[0].reasoning_levels = Some(vec!["medium".into(), "high".into()]);
    save(core, draft, "synthetic-test");
    let selection = ModelSelection::Managed {
        model_record_key: "reasoning".into(),
    };
    core.composer_choices.runtimes.push(RuntimeComposerChoices {
        runtime_id: "source".into(),
        runtime_type: RuntimeKind::Pi,
        last_chosen: TurnChoice {
            model: Some(selection.clone()),
            effort: Some("high".into()),
            permission_mode: None,
        },
    });
    let add = |effort| SendQueueOperation::Add {
        source_runtime_id: "source".into(),
        target_runtime_id: "source".into(),
        selection: Some(selection.clone()),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: "send after preparation".into(),
            attachments: Vec::new(),
            effort,
            permission_mode: None,
        },
    };
    core.send_queue("source:one", add(None)).unwrap();
    let implicit = core
        .session
        .send_queue
        .turns
        .back()
        .unwrap()
        .request
        .clone();
    assert_eq!(implicit.turn.effort, None);
    core.send_queue("source:one", add(Some("high".into())))
        .unwrap();
    let explicit = core
        .session
        .send_queue
        .turns
        .back()
        .unwrap()
        .request
        .clone();
    core.composer_choices.runtimes[0].last_chosen.effort = Some("medium".into());

    for (request, expected) in [(implicit, None), (explicit, Some("high"))] {
        let options = core
            .resolve_turn_request(
                &request.runtime_id,
                &request.conversation_id,
                request.selection.as_ref(),
                &request.turn,
            )
            .unwrap();
        assert_eq!(options.effort(), expected);
    }
}

#[test]
fn replacing_prepared_queue_input_keeps_target_and_never_reuses_bound_input() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    let queue = &mut core.session.send_queue;
    queue.turns[0].request.turn.attachments = vec!["/synthetic/captured.txt".into()];
    let replace = |revision, runtime: &str, effort: Option<&str>| SendQueueOperation::Replace {
        id: "head".into(),
        expected_revision: revision,
        target_runtime_id: runtime.into(),
        selection: None,
        retained_attachments: vec![0],
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: "edited before binding".into(),
            attachments: vec![],
            effort: effort.map(str::to_owned),
            permission_mode: None,
        },
    };
    for invalid in [
        replace(1, "source", None),
        replace(1, "target", Some("high")),
    ] {
        assert!(core.send_queue("source:one", invalid).is_err());
    }
    core.send_queue("source:one", replace(1, "target", None))
        .unwrap();
    assert_eq!(
        core.queued_preparation_state("work-1"),
        Some(PreparationState::Running)
    );
    core.sync_queued_preparation("work-1", PreparationState::Ready);
    let prepared = core.queued_prepared_candidate("work-1").unwrap();
    assert_eq!(prepared.turn.text, "edited before binding");
    assert_eq!(prepared.turn.attachments, ["/synthetic/captured.txt"]);
    assert!(
        core.send_queue("source:one", replace(2, "target", None))
            .is_err()
    );
    core.pause_queued_preparation("work-1");
    assert!(
        core.send_queue("source:one", replace(2, "target", None))
            .is_err()
    );
    assert_eq!(core.session.send_queue.turns[0].edit_revision, 2);
    core.unbind_queued_preparation("work-1");
    core.send_queue("source:one", replace(2, "target", None))
        .unwrap();
    assert_eq!(core.session.send_queue.turns[0].edit_revision, 3);
    assert_eq!(core.session.send_queue.paused, Some(QueuePause::SendFailed));
}
