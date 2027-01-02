use super::*;

#[test]
fn deepseek_model_switch_keeps_the_loaded_session() {
    acp_family_model_switch(crate::conversation::RuntimeKind::DeepSeek, None);
}

#[test]
fn acp_model_switch_keeps_the_loaded_session() {
    acp_family_model_switch(crate::conversation::RuntimeKind::Acp, None);
}

#[test]
fn deepseek_model_rejection_keeps_queue_head_unaccepted() {
    for failure in ["reject-model", "unconfirmed-model"] {
        acp_family_model_switch(crate::conversation::RuntimeKind::DeepSeek, Some(failure));
    }
}

#[test]
fn acp_model_rejection_keeps_queue_head_unaccepted() {
    for failure in ["reject-model", "unconfirmed-model"] {
        acp_family_model_switch(crate::conversation::RuntimeKind::Acp, Some(failure));
    }
}

fn acp_family_model_switch(kind: crate::conversation::RuntimeKind, failure: Option<&str>) {
    use crate::conversation::{QueuePause, RunState, RuntimeKind};
    let peer = AcpControlPeer::new(kind, false);
    let Response::SendTurn(first) = peer.send("first accepted prompt").unwrap() else {
        panic!("expected receipt for the first prompt");
    };
    let first_id = first.submitted_message_id.unwrap();
    let deepseek = kind == RuntimeKind::DeepSeek;
    let selection = Some(crate::ModelSelection::Native {
        provider_id: deepseek.then(|| "provider".into()),
        model_id: "next-model".into(),
    });
    if let Some(failure) = failure {
        fs::write(peer.fixture.0.join(failure), []).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while peer.snapshot().run_state != RunState::Idle {
        assert!(Instant::now() < deadline, "first prompt did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
    let text = "next prompt with a different model";
    if failure.is_some() {
        let result = peer.execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: peer.id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: selection.clone(),
            turn: control_turn(text),
        });
        assert!(
            result.is_err(),
            "model must be confirmed before direct send"
        );
    }
    peer.execute(Command::EditSendQueue {
        submission_id: None,
        runtime_id: "synthetic".into(),
        conversation_id: peer.id.clone(),
        operation: crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection,
            turn: control_turn(text),
        },
    })
    .unwrap();
    loop {
        let snapshot = peer.snapshot();
        if failure.is_some() && snapshot.follow_up.paused == Some(QueuePause::SendFailed) {
            assert_unaccepted_queue_head(&snapshot, text);
            assert!(
                snapshot.actions.can_send,
                "{kind:?}: setting failure retired the connection"
            );
            break;
        }
        if failure.is_none()
            && snapshot.follow_up.queue.is_empty()
            && snapshot.run_state == RunState::Idle
        {
            assert!(
                snapshot
                    .transcript_turns
                    .iter()
                    .any(|turn| turn.user_message_id == first_id)
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{kind:?} {:?}",
            snapshot.follow_up
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let wire = peer.wire();
    let prompts: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "session/prompt")
        .collect();
    let next_model = if deepseek {
        r#"[ "provider", "next-model" ]"#
    } else {
        "next-model"
    };
    assert!(
        wire.iter()
            .any(|record| record["method"] == "session/set_config_option"
                && record["value"] == next_model
                && record["pid"] == prompts[0]["pid"]
                && record["sessionId"] == prompts[0]["sessionId"]),
        "{kind:?} {wire:?}"
    );
    if failure.is_some() {
        assert_eq!(prompts.len(), 1, "{kind:?} {wire:?}");
    } else {
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["pid"], prompts[1]["pid"]);
        assert_eq!(prompts[0]["sessionId"], prompts[1]["sessionId"]);
        assert_eq!(prompts[1]["model"], next_model);
    }
    peer.app.close(true).unwrap();
}

#[test]
fn acp_config_intents_preserve_order_while_a_write_is_pending() {
    use crate::service::intent_tests::enqueue;
    let peer = AcpControlPeer::new(crate::conversation::RuntimeKind::Acp, false);
    let view = ClientViewId("control-view".into());
    let root = &peer.fixture.0;
    let set_model = |value: &str| Command::SetAcpSessionConfig {
        runtime_id: "synthetic".into(),
        conversation_id: peer.id.clone(),
        config_id: "model".into(),
        value: crate::AcpConfigValue::Select(value.into()),
    };
    fs::write(root.join("block-config"), []).unwrap();
    let first = enqueue(&peer.app, &view, set_model("next-model"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("config-entered").exists() {
        assert!(
            Instant::now() < deadline,
            "ACP did not receive the first setting"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let second = enqueue(&peer.app, &view, set_model("model"));
    peer.execute(Command::ReadComposerOwner).unwrap();
    fs::write(root.join("release-config"), []).unwrap();
    for reply in [first, second] {
        assert!(matches!(
            reply
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
                .response,
            Response::SetAcpSessionConfig(_)
        ));
    }
    let sent = peer
        .wire()
        .into_iter()
        .filter(|record| record["method"] == "session/set_config_option")
        .collect::<Vec<_>>();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["value"], "next-model");
    assert_eq!(sent[1]["value"], "model");
    peer.app.close(true).unwrap();
}

/// Fails when an ACP picker with no open session shows nothing and never learns the
/// catalog: the first read must say it is fetching, the probe must run behind it, and
/// the result must be announced and then served from the host.
#[test]
fn acp_catalog_without_a_session_is_probed_behind_a_fetching_answer() {
    use velune_application_api::{DataCursor, DataTopic};
    let peer = AcpControlPeer::new(crate::conversation::RuntimeKind::Acp, false);
    let picker = ClientViewId("picker-without-session".into());
    let read = || {
        let Response::ReadRuntimeModels(catalog) = peer
            .app
            .execute(
                picker.clone(),
                Command::ReadRuntimeModels {
                    runtime_id: "synthetic".into(),
                    conversation_id: None,
                    project: None,
                    model_id: None,
                    mode: Default::default(),
                },
            )
            .unwrap()
        else {
            panic!("expected runtime models");
        };
        catalog
    };
    let watch = |cursor| {
        let Response::AwaitChanges(notice) = peer
            .app
            .execute(
                ClientViewId("watcher".into()),
                Command::AwaitChanges {
                    list: None,
                    composer: None,
                    conversations: Vec::new(),
                    topics: vec![DataCursor {
                        topic: DataTopic::RuntimeModels,
                        cursor,
                    }],
                    wait_ms: 2500,
                },
            )
            .unwrap()
        else {
            panic!("expected a change notice")
        };
        notice.topics.first().map(|next| next.cursor)
    };
    let cursor = watch(0).expect("initial cursor");
    let first = read();
    assert!(
        first.retained_models().unwrap_or_default().is_empty() && first.attempt.is_some(),
        "{first:?}"
    );
    assert!(first.last_good.is_none() && first.attempt.is_some());
    let deadline = Instant::now() + Duration::from_secs(15);
    while watch(cursor).is_none() {
        assert!(
            Instant::now() < deadline,
            "the probed catalog was not announced"
        );
    }
    let known = read();
    assert!(
        !known.attempt.is_some()
            && known
                .last_good
                .as_ref()
                .map(|known| known.observed_at_ms)
                .is_some()
            && known.last_good.is_some(),
        "{known:?}"
    );
    assert!(
        known
            .retained_models()
            .unwrap_or_default()
            .iter()
            .any(|model| model.name == "Next"),
        "{known:?}"
    );
}

#[test]
fn changing_model_reopens_acp_only_when_the_session_servers_change() {
    use crate::{
        AssemblyCondition, AssemblyEffect, AssemblyRule, ResourceTemplate, ResourceTemplateContent,
        TemplateMcpTransport, conversation::RuntimeKind,
    };
    for kind in [RuntimeKind::Acp, RuntimeKind::Devin, RuntimeKind::DeepSeek] {
        let peer = AcpControlPeer::new(kind, true);
        let Response::SaveResourceTemplate(saved) = peer
            .execute(Command::SaveResourceTemplate {
                template: ResourceTemplate {
                    id: String::new(),
                    name: "reference".into(),
                    origin: None,
                    content: ResourceTemplateContent::Mcp {
                        transport: TemplateMcpTransport::Stdio {
                            command: "synthetic".into(),
                            args: vec![],
                            env: Default::default(),
                            cwd: None,
                        },
                        timeout_seconds: None,
                    },
                },
            })
            .unwrap()
        else {
            panic!("save")
        };
        peer.execute(Command::SaveAssemblyRule {
            rule: AssemblyRule {
                id: "next".into(),
                name: "next".into(),
                condition: AssemblyCondition {
                    runtime_id: Some("synthetic".into()),
                    model: Some("next-model".into()),
                    ..Default::default()
                },
                effect: AssemblyEffect::Enable,
                template_ids: vec![saved.summary.id],
            },
        })
        .unwrap();
        let selection = Some(crate::ModelSelection::Native {
            provider_id: (kind == RuntimeKind::DeepSeek).then(|| "provider".into()),
            model_id: "next-model".into(),
        });
        peer.execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: peer.id.clone(),
            target_runtime_id: "synthetic".into(),
            selection,
            turn: control_turn("different tools"),
        })
        .unwrap();
        let wire = peer.wire();
        let starts: Vec<_> = wire
            .iter()
            .filter(|rec| {
                matches!(
                    rec["method"].as_str(),
                    Some("session/new" | "session/resume" | "session/load")
                )
            })
            .collect();
        assert!(
            !starts.first().unwrap()["servers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "reference")
        );
        assert!(
            starts.last().unwrap()["servers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "reference"),
            "{kind:?}: {wire:?}"
        );
        peer.app.close(true).unwrap();
    }
}

#[test]
fn devin_model_switch_loads_the_rule_before_handshake_without_requiring_mcp() {
    use crate::{
        AssemblyCondition, AssemblyEffect, AssemblyRule, ResourceTemplate, ResourceTemplateContent,
    };
    let peer = AcpControlPeer::new(crate::conversation::RuntimeKind::Devin, true);
    let Response::SaveResourceTemplate(saved) = peer
        .execute(Command::SaveResourceTemplate {
            template: ResourceTemplate {
                id: String::new(),
                name: "conditional".into(),
                origin: None,
                content: ResourceTemplateContent::PathRule {
                    pattern: "src/**/*.rs".into(),
                    body: "synthetic rule".into(),
                },
            },
        })
        .unwrap()
    else {
        panic!("save")
    };
    peer.execute(Command::SaveAssemblyRule {
        rule: AssemblyRule {
            id: "next".into(),
            name: "next".into(),
            condition: AssemblyCondition {
                runtime_id: Some("synthetic".into()),
                model: Some("next-model".into()),
                ..Default::default()
            },
            effect: AssemblyEffect::Enable,
            template_ids: vec![saved.summary.id],
        },
    })
    .unwrap();
    peer.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: peer.id.clone(),
        target_runtime_id: "synthetic".into(),
        selection: Some(crate::ModelSelection::Native {
            provider_id: None,
            model_id: "next-model".into(),
        }),
        turn: control_turn("switch"),
    })
    .unwrap();
    let wire = peer.wire();
    let mut handshakes = wire.iter().filter(|rec| rec["method"] == "initialize");
    assert_eq!(handshakes.next().unwrap()["hasRule"], false);
    assert!(handshakes.any(|rec| rec["hasRule"] == true), "{wire:?}");
    peer.app.close(true).unwrap();
}

#[test]
fn acp_catalog_survives_a_session_without_model_options() {
    for kind in [
        crate::conversation::RuntimeKind::Devin,
        crate::conversation::RuntimeKind::Acp,
    ] {
        let peer = AcpControlPeer::new(kind, true);
        let read = || {
            let Response::ReadRuntimeModels(catalog) = peer
                .execute(Command::ReadRuntimeModels {
                    runtime_id: "synthetic".into(),
                    conversation_id: None,
                    project: None,
                    model_id: None,
                    mode: Default::default(),
                })
                .unwrap()
            else {
                panic!("expected runtime models")
            };
            catalog
        };
        peer.send("first accepted prompt").unwrap();
        let wait = || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while peer.snapshot().run_state != crate::conversation::RunState::Idle {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait();
        let first = read();
        assert!(
            first
                .retained_models()
                .unwrap_or_default()
                .iter()
                .any(|model| model.name == "Next"),
            "{first:?}"
        );
        peer.send("omit session selector").unwrap();
        wait();
        let next = read();
        assert_eq!(
            next.retained_models().unwrap_or_default(),
            first.retained_models().unwrap_or_default(),
            "{kind:?}"
        );
        assert!(
            next.last_good
                .as_ref()
                .map(|known| known.observed_at_ms)
                .is_some(),
            "must reuse observed catalog"
        );
    }
}

#[test]
fn devin_current_effort_observation_matches_send_admission() {
    use velune_application_api::{
        ComposerRuntimeChoice, ComposerTargetChoices, ComposerTargetRequest, EffortSource,
        TurnChoice, resolve_next_turn,
    };
    let fixture = Fixture(TempRoot::new("devin-active-effort"));
    let binary = fixture.0.join("peer");
    fs::write(&binary, include_str!("../fixtures/acp_control.py")).unwrap();
    fs::write(fixture.0.join("can-load"), []).unwrap();
    fs::write(fixture.0.join("effort-options"), []).unwrap();
    let peer = AcpControlPeer::launch(fixture, &binary, crate::conversation::RuntimeKind::Devin);
    let Response::ReadComposerOwner(owner) = peer.execute(Command::ReadComposerOwner).unwrap()
    else {
        panic!("owner")
    };
    let model = crate::ModelSelection::Native {
        provider_id: None,
        model_id: "model".into(),
    };
    let choice = TurnChoice {
        model: Some(model.clone()),
        effort: Some("high".into()),
        ..Default::default()
    };
    let Response::ReadComposerTargetBasis(basis) = peer
        .execute(Command::ReadComposerTargetBasis {
            request: ComposerTargetRequest {
                runtime_id: "synthetic".into(),
                conversation_id: Some(peer.id.clone()),
            },
            choices: Some(ComposerTargetChoices {
                choice_edited: true,
                choices: vec![ComposerRuntimeChoice {
                    owner_id: owner,
                    runtime_id: "synthetic".into(),
                    choice,
                }],
                ..Default::default()
            }),
        })
        .unwrap()
    else {
        panic!("basis")
    };
    let next = resolve_next_turn(basis.input);
    let evidence = next.effort_observation.unwrap();
    assert_eq!(evidence.source, EffortSource::ActiveSession);
    assert_eq!(evidence.levels.as_deref().unwrap(), ["low"]);
    assert!(!next.can_start);
    let mut turn = control_turn("must not send");
    turn.effort = Some("high".into());
    assert!(
        peer.execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            conversation_id: peer.id.clone(),
            selection: Some(model),
            turn,
        })
        .is_err()
    );
    peer.app.close(true).unwrap();
}
