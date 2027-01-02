use super::*;
use serde_json::Value;

fn follow_json(core: &mut CoreRuntime) -> Value {
    let snapshot = core
        .snapshot_result()
        .expect("queue action fixture snapshot")
        .snapshot
        .expect("queue action fixture conversation");
    serde_json::to_value(snapshot.follow_up).expect("serialize follow-up")
}

fn queued_json(follow: &Value, id: &str) -> Value {
    follow["queue"]
        .as_array()
        .expect("queue array")
        .iter()
        .find(|item| item["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("missing queued item {id}"))
}

fn action_state(item: &Value, name: &str) -> (bool, Option<String>) {
    let action = item
        .get("actions")
        .and_then(|actions| actions.get(name))
        .unwrap_or_else(|| {
            panic!(
                "snapshot must carry core-reviewed queue action {name}; clients now recompute it and can enable rejected operations"
            )
        });
    (
        action["enabled"].as_bool().expect("action enabled flag"),
        action["disabledReason"].as_str().map(str::to_owned),
    )
}

fn turn_from_json(item: &Value) -> ComposedTurn {
    let context = &item["editContext"];
    ComposedTurn {
        ignore_daily_limit: false,
        text: item["text"].as_str().expect("queued text").into(),
        attachments: item["attachments"]
            .as_array()
            .expect("queued attachments")
            .iter()
            .map(|path| path.as_str().expect("attachment path").to_owned())
            .collect(),
        effort: context["effort"].as_str().map(str::to_owned),
        permission_mode: context["permissionMode"].as_str().map(str::to_owned),
    }
}

fn operation_for(item: &Value, name: &str) -> SendQueueOperation {
    let id = item["id"].as_str().expect("queued id").to_owned();
    let action = &item["actions"][name];
    let revision = action["expectedRevision"].as_u64();
    match name {
        "edit" => {
            let context = &item["editContext"];
            let attachments = item["attachments"].as_array().expect("queued attachments");
            SendQueueOperation::Replace {
                id,
                expected_revision: revision.expect("reviewed edit revision"),
                target_runtime_id: context["runtimeId"].as_str().unwrap_or("target").into(),
                selection: serde_json::from_value(context["selection"].clone())
                    .expect("queued selection"),
                retained_attachments: (0..attachments.len() as u32).collect(),
                turn: turn_from_json(item),
            }
        }
        "withdraw" => SendQueueOperation::Withdraw {
            id,
            expected_revision: revision.expect("reviewed withdraw revision"),
        },
        "remove" => SendQueueOperation::Remove {
            id,
            expected_revision: revision,
        },
        "steer" => SendQueueOperation::Steer {
            id,
            expected_revision: revision,
        },
        "retryUnknown" => SendQueueOperation::RetryUnknown {
            id,
            operation_id: action["operationId"]
                .as_str()
                .unwrap_or("missing reviewed operation")
                .into(),
        },
        "discardUnknown" => SendQueueOperation::DiscardUnknown {
            id,
            operation_id: action["operationId"]
                .as_str()
                .unwrap_or("missing reviewed operation")
                .into(),
        },
        other => panic!("unknown queue action {other}"),
    }
}

fn submit(fixture: &mut Fixture, operation: SendQueueOperation) -> Result<(), RuntimeError> {
    if matches!(operation, SendQueueOperation::Withdraw { .. }) {
        let view = crate::ClientViewId("queue-action-review".into());
        return fixture
            .application
            .execute_command(
                crate::Command::EditSendQueue {
                    submission_id: None,
                    runtime_id: "source".into(),
                    conversation_id: "source:one".into(),
                    operation,
                },
                false,
                &view,
            )
            .map(|_| ())
            .map_err(RuntimeError::from);
    }
    fixture
        .application
        .runtime
        .send_queue("source:one", operation)
        .map(|_| ())
}

fn assert_action_matches_submission(configure: fn(&mut CoreRuntime), id: &str, name: &str) {
    let mut fixture = Fixture::new();
    configure(&mut fixture.application.runtime);
    let item = queued_json(&follow_json(&mut fixture.application.runtime), id);
    let (enabled, reason) = action_state(&item, name);
    let operation = operation_for(&item, name);
    let result = submit(&mut fixture, operation);
    assert_eq!(
        result.is_ok(),
        enabled,
        "snapshot action {name} on {id} disagrees with the submission result"
    );
    if !enabled {
        let error = result.expect_err("disabled queue action was accepted");
        let failure = velune_application_api::Failure::from(&error);
        assert_eq!(
            Some(failure.message.as_str()),
            reason.as_deref(),
            "snapshot action {name} on {id} does not carry the submission reason"
        );
    }
}

fn assert_moves_match_submission(configure: fn(&mut CoreRuntime), id: &str) {
    let mut fixture = Fixture::new();
    configure(&mut fixture.application.runtime);
    let follow = follow_json(&mut fixture.application.runtime);
    let queue = follow["queue"].as_array().expect("queue array");
    let local_start_row = queue
        .iter()
        .position(|item| item["id"] == "head")
        .expect("local head row") as u64;
    let item = queued_json(&follow, id);
    let moves = item["actions"]["moves"]
        .as_array()
        .expect("reviewed move list")
        .clone();
    for target in moves {
        let operation_index = target["operationIndex"]
            .as_u64()
            .expect("reviewed move operation index");
        assert_eq!(
            target["rowIndex"].as_u64().expect("reviewed move row"),
            local_start_row + operation_index,
            "move rowIndex must address the combined display list while operationIndex stays local"
        );
        let mut fixture = Fixture::new();
        configure(&mut fixture.application.runtime);
        let operation = SendQueueOperation::Move {
            id: id.into(),
            index: operation_index as u32,
            expected_revision: Some(
                target["expectedRevision"]
                    .as_u64()
                    .expect("reviewed move revision"),
            ),
        };
        let result = submit(&mut fixture, operation);
        let enabled = target["enabled"].as_bool().expect("move enabled flag");
        assert_eq!(
            result.is_ok(),
            enabled,
            "snapshot move on {id} to {:?} disagrees with the submission result",
            target["operationIndex"]
        );
        if !enabled {
            let error = result.expect_err("disabled queue move was accepted");
            let failure = velune_application_api::Failure::from(&error);
            assert_eq!(
                Some(failure.message.as_str()),
                target["disabledReason"].as_str(),
                "snapshot move on {id} does not carry the submission reason"
            );
        }
    }
}

fn ordinary(core: &mut CoreRuntime) {
    core.session.send_queue.preparation = None;
}

fn native_prefixed(core: &mut CoreRuntime) {
    ordinary(core);
    let mut native = core
        .session
        .send_queue
        .turns
        .front()
        .expect("queue fixture head")
        .public();
    native.id = "cohub-queued:prefix".into();
    native.edit_context = None;
    native.operation_id = Some("native-op".into());
    core.session
        .history_mut()
        .expect("queue fixture history")
        .snapshot
        .follow_up
        .queue
        .push(native);
}

fn failed_retry(core: &mut CoreRuntime) {
    ordinary(core);
    core.session.send_queue.paused = Some(QueuePause::SendFailed);
    core.session.send_queue.turns[0].delivery = QueueDelivery::NotAccepted {
        operation_id: "failed-op".into(),
    };
}

fn preparing(core: &mut CoreRuntime) {
    let gate = core
        .session
        .send_queue
        .preparation
        .as_mut()
        .expect("preparation fixture");
    gate.state = PreparationState::Running;
    gate.dispatching = false;
    gate.request_bound = false;
}

fn dispatching(core: &mut CoreRuntime) {
    let gate = core
        .session
        .send_queue
        .preparation
        .as_mut()
        .expect("preparation fixture");
    gate.dispatching = true;
    gate.request_bound = true;
}

fn awaiting(core: &mut CoreRuntime) {
    core.session.send_queue.preparation = None;
    core.session.send_queue.turns[0].delivery = QueueDelivery::Unknown {
        operation_id: "unknown-op".into(),
    };
    core.session.send_queue.paused = Some(QueuePause::DeliveryUnknown);
}

fn check_local_matrix(configure: fn(&mut CoreRuntime), label: &str) {
    for id in ["head", "tail"] {
        for action in [
            "edit",
            "withdraw",
            "remove",
            "steer",
            "retryUnknown",
            "discardUnknown",
        ] {
            assert_action_matches_submission(configure, id, action);
        }
        assert_moves_match_submission(configure, id);
    }
    let mut fixture = Fixture::new();
    configure(&mut fixture.application.runtime);
    let follow = follow_json(&mut fixture.application.runtime);
    assert!(
        follow["queue"]
            .as_array()
            .expect("queue array")
            .iter()
            .all(|item| {
                item.get("deliveryLocked")
                    .and_then(Value::as_bool)
                    .is_some()
            }),
        "{label}: every queued item must carry the core-owned deliveryLocked display fact"
    );
}

#[test]
fn reviewed_actions_match_submission_in_local_queue_states() {
    for (configure, label) in [
        (ordinary as fn(&mut CoreRuntime), "ordinary idle queue"),
        (
            native_prefixed as fn(&mut CoreRuntime),
            "local queue behind a native queue item",
        ),
        (
            failed_retry as fn(&mut CoreRuntime),
            "failed head waiting for resume",
        ),
        (preparing as fn(&mut CoreRuntime), "context preparation"),
        (dispatching as fn(&mut CoreRuntime), "dispatching head"),
        (awaiting as fn(&mut CoreRuntime), "unknown delivery lock"),
    ] {
        check_local_matrix(configure, label);
    }
}

#[test]
fn preparation_makes_every_snapshot_steer_unavailable_for_the_same_reason_as_submission() {
    let mut fixture = Fixture::new();
    preparing(&mut fixture.application.runtime);
    let follow = follow_json(&mut fixture.application.runtime);
    for id in ["head", "tail"] {
        let item = queued_json(&follow, id);
        let (enabled, reason) = action_state(&item, "steer");
        assert!(
            !enabled,
            "preparation must be reflected in the reviewed steer action"
        );
        let result = fixture.application.runtime.send_queue(
            "source:one",
            SendQueueOperation::Steer {
                id: id.into(),
                expected_revision: Some(1),
            },
        );
        let error = result.expect_err("steer during preparation was accepted");
        let failure = velune_application_api::Failure::from(&error);
        assert_eq!(reason.as_deref(), Some(failure.message.as_str()));
    }
}

#[test]
fn external_queue_actions_report_the_holder_owns_the_message() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.application.runtime;
    native_prefixed(core);
    let queue = &mut core.session.history_mut().unwrap().snapshot.follow_up.queue;
    queue[0].id = "codex-queued:native".into();
    queue[0].operation_id = None;
    let follow = follow_json(core);
    let item = queued_json(&follow, "codex-queued:native");
    let result = core.send_queue(
        "source:one",
        SendQueueOperation::Remove {
            id: "codex-queued:native".into(),
            expected_revision: None,
        },
    );
    let reason =
        velune_application_api::Failure::from(&result.expect_err("external queue is read-only"))
            .message
            .clone();
    for name in [
        "edit",
        "withdraw",
        "remove",
        "steer",
        "retryUnknown",
        "discardUnknown",
    ] {
        assert_eq!(action_state(&item, name), (false, Some(reason.clone())));
    }
    assert_eq!(item["actions"]["moves"], json!([]));
}
