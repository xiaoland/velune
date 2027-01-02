use super::*;
fn send_from_cohub_composer(use_agent: bool, permission: ComposerPermission) {
    use velune_application_api::{
        ComposerTargetRequest, TurnChoiceChange, change_next_turn, resolve_next_turn,
    };
    let root = TempRoot::new("cohub-composer-permission");
    root.touch("settled-address-prompts");
    if matches!(permission, ComposerPermission::DefaultOnly) {
        root.touch("empty-address-permissions");
    }
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-composer-permission".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let account = "cohub-1";
    let conversation = "cohub-1:space/session";
    let target = if use_agent { &agent.id } else { account };
    execute(Command::OpenConversation {
        runtime_id: account.into(),
        conversation_id: conversation.into(),
    })
    .unwrap();
    let Response::ReadComposerOwner(owner) = execute(Command::ReadComposerOwner).unwrap() else {
        panic!("composer owner response");
    };
    let Response::ReadComposerTargetBasis(mut basis) = execute(Command::ReadComposerTargetBasis {
        request: ComposerTargetRequest {
            runtime_id: account.into(),
            conversation_id: Some(conversation.into()),
        },
        choices: Some(velune_application_api::ComposerTargetChoices {
            runtime_id: Some(target.into()),
            runtime_owner_id: Some(owner),
            choice_edited: true,
            ..Default::default()
        }),
    })
    .unwrap() else {
        panic!("composer basis response");
    };
    assert_eq!(basis.input.runtime_id, target);
    let Response::ReadRuntimeModels(models) =
        execute(composer_models(target.into(), Some(conversation.into()))).unwrap()
    else {
        panic!("composer model catalog response");
    };
    basis.input.catalog = models.fresh_models().map(<[_]>::to_vec);
    let next = resolve_next_turn(basis.input.clone());
    if !use_agent || matches!(permission, ComposerPermission::DefaultOnly) {
        assert!(next.permission_modes.is_empty());
    }
    let choose_permission = matches!(permission, ComposerPermission::Advertised);
    let modes: Vec<Option<String>> = if choose_permission {
        assert!(!next.permission_modes.is_empty());
        next.permission_modes
            .iter()
            .map(|mode| Some(mode.id.clone()))
            .collect()
    } else {
        vec![None]
    };
    for (index, mode) in modes.into_iter().enumerate() {
        if mode.is_some() {
            basis.input.kept = Some(
                change_next_turn(
                    next.clone(),
                    None,
                    TurnChoiceChange::PermissionMode { mode },
                )
                .unwrap()
                .choice,
            );
        }
        let resolved = resolve_next_turn(basis.input.clone());
        let selected = resolved.permission_mode.map(|mode| mode.id);
        assert_eq!(selected.is_some(), choose_permission);
        assert_eq!(resolved.model.is_some(), use_agent);
        let result = execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: account.into(),
            conversation_id: conversation.into(),
            target_runtime_id: resolved.runtime_id,
            selection: resolved.model,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "Synthetic address prompt".into(),
                effort: resolved.effective_effort,
                permission_mode: selected.clone(),
                attachments: vec![],
            },
        });
        match result {
            Ok(Response::SendTurn(_)) => {}
            Err(error)
                if error.code == "invalid" && error.message == "此运行时不提供该权限模式" =>
            {
                assert!(!root.join("address-prompts.jsonl").exists());
                panic!(
                    "valid composer permission rejected before prompt: invalid / 此运行时不提供该权限模式"
                );
            }
            Err(error) => panic!("composer send failed unexpectedly: {error:?}"),
            Ok(_) => panic!("composer send response"),
        }
        let log = fs::read_to_string(root.join("address-prompts.jsonl")).unwrap();
        assert_eq!(log.lines().count(), index + 1);
        let prompt: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        assert_eq!(prompt["harness"].as_str(), use_agent.then_some("claude"));
        if !use_agent {
            assert!(prompt["model"].is_null());
        }
        assert_eq!(prompt["approvalMode"].as_str(), selected.as_deref());
    }
}
fn save_scoped_draft(
    app: &ApplicationService,
    view: &ClientViewId,
    conversation: &str,
    choices: &velune_application_api::ComposerTargetChoices,
) -> velune_application_api::ComposerInputUpdate {
    use velune_application_api::{
        ComposerContextKey, ComposerInputContent, ComposerInputOperation,
    };
    let manage = |operation| Command::ManageComposerInputs { operation };
    let Response::ReadComposerOwner(owner_id) = app
        .execute(view.clone(), Command::ReadComposerOwner)
        .unwrap()
    else {
        panic!("composer inputs")
    };
    let context = ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: conversation.into(),
    };
    let Response::UploadComposerAttachment(attachment) = app
        .execute(
            view.clone(),
            Command::UploadComposerAttachment {
                name: "synthetic.txt".into(),
                bytes: b"keep this attachment".to_vec(),
            },
        )
        .unwrap()
    else {
        panic!("composer attachment")
    };
    app.execute(
        view.clone(),
        manage(ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: "00000000-0000-4000-8000-000000000001".into(),
            seed: ComposerInputContent {
                text: "Synthetic address prompt".into(),
                attachments: vec![attachment],
            },
        }),
    )
    .unwrap();
    let Response::ManageComposerInputs(before) = app
        .execute(
            view.clone(),
            manage(ComposerInputOperation::EnsureTarget {
                context,
                seed: velune_application_api::ComposerTargetChoices {
                    runtime_owner_id: Some(owner_id),
                    ..choices.clone()
                },
            }),
        )
        .unwrap()
    else {
        panic!("saved composer inputs")
    };
    before
}
fn read_scoped_cohub_composer(split: bool) {
    use velune_application_api::{ComposerContextKey, ComposerInputOperation};
    let root = TempRoot::new("cohub-composer-space");
    root.touch("settled-address-prompts");
    root.touch("shared-address-registration");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-composer-space".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let account = "cohub-1";
    let conversation = "cohub-1:space/session";
    let choices = velune_application_api::ComposerTargetChoices {
        runtime_id: Some(agent.id.clone()),
        choice_edited: true,
        ..Default::default()
    };
    let manage = |operation| Command::ManageComposerInputs { operation };
    let saved_draft = if split {
        let before = save_scoped_draft(&app, &view, conversation, &choices);
        app.close(false).unwrap();
        root.touch("split-address-spaces");
        Some(before)
    } else {
        None
    };
    let app = if split {
        open_cohub_agent_fixture(&root)
    } else {
        app
    };
    let execute = |command| app.execute(view.clone(), command);
    execute(Command::ReadConfiguration).unwrap();
    execute(Command::OpenConversation {
        runtime_id: account.into(),
        conversation_id: conversation.into(),
    })
    .unwrap();
    let basis_for = |choices| {
        execute(Command::ReadComposerTargetBasis {
            request: velune_application_api::ComposerTargetRequest {
                runtime_id: account.into(),
                conversation_id: Some(conversation.into()),
            },
            choices: Some(choices),
        })
    };
    let basis = basis_for(choices.clone());
    let send_model = |selection| {
        execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: account.into(),
            conversation_id: conversation.into(),
            target_runtime_id: agent.id.clone(),
            selection: Some(selection),
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "Synthetic address prompt".into(),
                effort: None,
                permission_mode: (!split).then(|| "read_only".into()),
                attachments: vec![],
            },
        })
    };
    let wrong_model = crate::ModelSelection::Native {
        provider_id: None,
        model_id: "other-model".into(),
    };
    let catalog_log = root.join("address-model-spaces.log");
    let prompt_log = root.join("address-prompts.jsonl");
    if !split {
        let refusal = send_model(wrong_model.clone())
            .err()
            .expect("native prompt refusal");
        assert!(refusal.message.contains("Synthetic native model refusal"));
        assert!(!catalog_log.exists(), "send must not fetch a cold catalog");
        assert_eq!(fs::read_to_string(&prompt_log).unwrap().lines().count(), 1);
    }
    let models = execute(composer_models(agent.id.clone(), Some(conversation.into())));
    let observed_selection = if let Ok(Response::ReadRuntimeModels(models)) = &models {
        Some(models.retained_models().unwrap()[0].selection.clone())
    } else {
        None
    };
    if !split {
        let refusal = send_model(wrong_model.clone())
            .err()
            .expect("cached catalog refusal");
        assert!(
            refusal
                .message
                .contains("Space「space」未提供所选代理的模型")
        );
        assert_eq!(fs::read_to_string(&prompt_log).unwrap().lines().count(), 1);
        assert_eq!(fs::read_to_string(&catalog_log).unwrap(), "space\n");
    }
    let sent = send_model(observed_selection.unwrap_or(wrong_model));
    let calls = fs::read_to_string(prompt_log).unwrap_or_default();
    let reads = fs::read_to_string(catalog_log).unwrap_or_default();
    if split {
        assert!(
            calls.is_empty(),
            "cross-Space prompt reached the bridge: {calls}; catalog Spaces: {reads}"
        );
        for result in [basis, models, sent] {
            let diagnostic = result
                .err()
                .expect("stale imported registration should require reselection");
            assert!(
                diagnostic.message.contains("rt-9")
                    && diagnostic.message.contains("rt-10")
                    && diagnostic.message.contains("导入代理"),
                "{}",
                diagnostic.message
            );
        }
        assert!(!reads.lines().any(|space| space == "other"));
        let Response::ManageComposerInputs(after) = execute(manage(ComposerInputOperation::Read {
            since_revision: None,
        }))
        .unwrap() else {
            panic!("reopened composer inputs")
        };
        assert_eq!(saved_draft.unwrap().state, after.state);
        let Response::DiscoverAgentHarnesses(candidates) =
            execute(Command::DiscoverAgentHarnesses {
                runtime_id: "cohub-1@rt-10".into(),
            })
            .unwrap()
        else {
            panic!("current registration discovery")
        };
        execute(Command::UpsertAgentHarness {
            harness: candidates.into_iter().next().unwrap().harness,
        })
        .unwrap();
        let Response::ReadConfiguration(configuration) =
            execute(Command::ReadConfiguration).unwrap()
        else {
            panic!("configuration")
        };
        let current = configuration
            .runtime_instances
            .iter()
            .find(|item| item.id == "cohub-1#claude@rt-10")
            .unwrap();
        let diagnostic = basis_for(choices.clone())
            .err()
            .expect("selecting the old registration still fails");
        assert!(
            diagnostic.message.contains(&current.name),
            "{}",
            diagnostic.message
        );

        let after = after.state.unwrap();
        let context = ComposerContextKey::Conversation {
            owner_id: after.owner_id.clone(),
            conversation_id: conversation.into(),
        };
        let old = after
            .targets
            .iter()
            .find(|target| target.context == context)
            .unwrap();
        assert_eq!(old.choices.runtime_id, choices.runtime_id);
        let Response::ManageComposerInputs(rebound) =
            execute(manage(ComposerInputOperation::SaveTarget {
                context: context.clone(),
                expected_revision: Some(old.revision),
                choices: velune_application_api::ComposerTargetChoices {
                    runtime_id: Some(current.id.clone()),
                    runtime_owner_id: Some(after.owner_id.clone()),
                    choice_edited: true,
                    ..Default::default()
                },
            }))
            .unwrap()
        else {
            panic!("save replacement target")
        };
        let rebound = rebound.state.unwrap();
        assert_eq!(rebound.inputs, after.inputs);
        let binding = rebound
            .bindings
            .iter()
            .find(|binding| binding.context == context)
            .unwrap();
        let draft = rebound
            .inputs
            .iter()
            .find(|input| input.id == binding.input_id)
            .unwrap();
        assert_eq!(draft.content.text, "Synthetic address prompt");
        assert_eq!(draft.content.attachments.len(), 1);
        let target = rebound
            .targets
            .iter()
            .find(|target| target.context == context)
            .unwrap();
        assert!(basis_for(target.choices.clone()).is_ok());
        let Response::ReadRuntimeModels(models) = execute(composer_models(
            current.id.clone(),
            Some(conversation.into()),
        ))
        .unwrap() else {
            panic!("replacement catalog")
        };
        execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: account.into(),
            conversation_id: conversation.into(),
            target_runtime_id: current.id.clone(),
            selection: Some(models.retained_models().unwrap()[0].selection.clone()),
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: draft.content.text.clone(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            },
        })
        .unwrap();
        let captured = fs::read_to_string(root.join("address-prompts.jsonl")).unwrap();
        let prompt: serde_json::Value = serde_json::from_str(captured.trim()).unwrap();
        assert_eq!(prompt["space"], "space");
        assert_eq!(prompt["model"], "space-model");
    } else {
        let Response::ReadComposerTargetBasis(basis) = basis.unwrap() else {
            panic!("composer basis")
        };
        let next = velune_application_api::resolve_next_turn(basis.input);
        let Some(velune_application_api::PermissionOptions::Known { modes }) =
            next.permission_options
        else {
            panic!("composer must expose the permission catalog of the conversation Space");
        };
        let ids: Vec<_> = modes.into_iter().map(|mode| mode.id).collect();
        assert_eq!(ids, ["read_only"]);
        assert!(sent.is_ok(), "same-Space permission was refused");
        assert!(!reads.is_empty() && reads.lines().all(|space| space == "space"));
        assert_eq!(calls.lines().count(), 2);
        let prompt: serde_json::Value =
            serde_json::from_str(calls.lines().last().unwrap()).unwrap();
        assert_eq!(prompt["space"], "space");
        assert_eq!(prompt["model"], "space-model");
        assert_eq!(prompt["approvalMode"], "read_only");
    }
}

fn composer_models(runtime_id: String, conversation_id: Option<String>) -> Command {
    Command::ReadRuntimeModels {
        runtime_id,
        conversation_id,
        project: None,
        model_id: None,
        mode: Default::default(),
    }
}

#[test]
fn cohub_composer_rejects_a_different_registration_in_the_conversation_space() {
    read_scoped_cohub_composer(true);
}

#[test]
fn cohub_composer_uses_permissions_of_the_conversation_space() {
    read_scoped_cohub_composer(false);
}

#[test]
fn cohub_composer_permission_sends_advertised_modes() {
    send_from_cohub_composer(true, ComposerPermission::Advertised);
}

#[test]
fn cohub_composer_permission_sends_agent_default() {
    send_from_cohub_composer(true, ComposerPermission::Default);
}

#[test]
fn cohub_composer_permission_sends_configured_account_default() {
    send_from_cohub_composer(false, ComposerPermission::Default);
}

#[test]
fn cohub_composer_permission_empty_list_allows_agent_default() {
    send_from_cohub_composer(true, ComposerPermission::DefaultOnly);
}

fn with_unknown_cohub_permissions(
    states: &[&str],
    mut check: impl FnMut(&TempRoot, &ApplicationService, &ClientViewId, &str) -> Result<(), Failure>,
) {
    let mut failures = Vec::new();
    for state in states {
        let root = TempRoot::new("cohub-unknown-permissions");
        root.write(
            "cohub_history.mjs",
            include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
        );
        root.write(
            "cohub_rpc.mjs",
            include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
        );
        let view = ClientViewId("cohub-unknown-permissions".into());
        let app = open_cohub_agent_fixture(&root);
        let agent = import_cohub_fixture_agent(&root, &app, &view);
        app.close(false).unwrap();
        root.touch(format!("{state}-address-permissions"));
        let app = open_cohub_agent_fixture(&root);
        app.execute(view.clone(), Command::ReadConfiguration)
            .unwrap();
        app.execute(
            view.clone(),
            Command::OpenConversation {
                runtime_id: "cohub-1".into(),
                conversation_id: "cohub-1:space/session".into(),
            },
        )
        .unwrap();
        if let Err(error) = check(&root, &app, &view, &agent.id) {
            failures.push((state, error.into_details().code));
        }
    }
    assert!(
        failures.is_empty(),
        "unknown permissions blocked the expected path: {failures:?}"
    );
}

#[test]
fn cohub_unknown_permissions_preserve_the_submitted_choice() {
    with_unknown_cohub_permissions(&["unobserved", "unreported"], |root, app, view, target| {
        let execute = |permission_mode| {
            app.execute(
                view.clone(),
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: "cohub-1".into(),
                    conversation_id: "cohub-1:space/session".into(),
                    target_runtime_id: target.into(),
                    selection: Some(crate::ModelSelection::Native {
                        provider_id: None,
                        model_id: "matrix-model".into(),
                    }),
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: "Synthetic address prompt".into(),
                        effort: None,
                        permission_mode,
                        attachments: vec![],
                    },
                },
            )
        };
        let mode = root
            .join("unobserved-address-permissions")
            .is_file()
            .then(|| "auto".to_owned());
        execute(mode.clone())?;
        let log = root.join("address-prompts.jsonl");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !log.is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let prompt = fs::read_to_string(log).unwrap();
        let prompt: serde_json::Value =
            serde_json::from_str(prompt.lines().next().unwrap()).unwrap();
        assert_eq!(prompt["approvalMode"].as_str(), mode.as_deref());
        Ok(())
    });
}

#[test]
fn cohub_unknown_permissions_leave_composer_models_and_effort_available() {
    use velune_application_api::{
        ComposerTargetChoices, ComposerTargetRequest, PermissionOptions, resolve_next_turn,
    };

    with_unknown_cohub_permissions(&["unobserved", "unreported"], |_, app, view, target| {
        let execute = |command| app.execute(view.clone(), command);
        let Response::ReadComposerOwner(owner) = execute(Command::ReadComposerOwner)? else {
            panic!("composer owner response");
        };
        let conversation_id = Some("cohub-1:space/session".into());
        let Response::ReadComposerTargetBasis(mut basis) =
            execute(Command::ReadComposerTargetBasis {
                request: ComposerTargetRequest {
                    runtime_id: "cohub-1".into(),
                    conversation_id: conversation_id.clone(),
                },
                choices: Some(ComposerTargetChoices {
                    runtime_id: Some(target.into()),
                    runtime_owner_id: Some(owner),
                    choice_edited: true,
                    ..Default::default()
                }),
            })?
        else {
            panic!("composer basis response");
        };
        let Response::ReadRuntimeModels(models) =
            execute(composer_models(target.into(), conversation_id))?
        else {
            panic!("composer model catalog response");
        };
        basis.input.catalog = models.fresh_models().map(<[_]>::to_vec);
        let next = resolve_next_turn(basis.input);
        assert_eq!(next.runtime_id, target);
        assert!(matches!(
            next.permission_options,
            Some(PermissionOptions::Unknown { .. })
        ));
        assert!(next.permission_modes.is_empty());
        assert!(next.permission_mode.is_none());
        assert_eq!(next.model_name.as_deref(), Some("Matrix model"));
        assert!(next.effort_ready);
        assert_eq!(next.efforts, ["low", "high"]);
        Ok(())
    });
}

#[test]
fn cohub_space_read_failure_reaches_catalog_consumer() {
    use velune_application_api::{ComposerTargetRequest, resolve_next_turn};

    let root = TempRoot::new("cohub-space-read-failure");
    root.write(
        "cohub_history.mjs",
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    );
    root.write(
        "cohub_rpc.mjs",
        include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    );
    let view = ClientViewId("cohub-space-read-failure".into());
    let app = open_cohub_agent_fixture(&root);
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let read = |app: &ApplicationService| {
        app.execute(
            view.clone(),
            composer_models(agent.id.clone(), Some("cohub-1:space/session".into())),
        )
    };
    assert!(
        matches!(read(&app), Ok(Response::ReadRuntimeModels(models)) if !models.retained_models().unwrap_or_default().is_empty())
    );
    app.close(false).unwrap();
    root.touch("unreadable-address-space");
    let app = open_cohub_agent_fixture(&root);
    // The refresh behind the remembered list fails: the list stays, the failure beside it.
    assert!(
        matches!(read(&app), Ok(Response::ReadRuntimeModels(models)) if models.attempt.is_some())
    );
    let kept = until(|| match read(&app) {
        Ok(Response::ReadRuntimeModels(models)) if !models.attempt.is_some() => Some(models),
        _ => None,
    });
    let failed = kept.failure.as_ref().expect("failure beside the list");
    assert!(
        !kept.retained_models().unwrap_or_default().is_empty()
            && failed.cause.message.contains("访问权限")
    );
    app.execute(
        view.clone(),
        Command::OpenConversation {
            runtime_id: "cohub-1".into(),
            conversation_id: "cohub-1:space/session".into(),
        },
    )
    .unwrap();
    let Response::ReadComposerTargetBasis(basis) = app
        .execute(
            view,
            Command::ReadComposerTargetBasis {
                request: ComposerTargetRequest {
                    runtime_id: "cohub-1".into(),
                    conversation_id: Some("cohub-1:space/session".into()),
                },
                choices: None,
            },
        )
        .unwrap()
    else {
        panic!("composer basis response")
    };
    assert!(basis.input.turn_settings.is_empty());
    let next = resolve_next_turn(basis.input);
    assert!(next.has_current && next.current_model.is_none() && next.delivery_model.is_none());
}

#[test]
fn cohub_composer_recovers_the_imported_agent_from_an_old_history_address() {
    use velune_application_api::{ComposerTargetChoices, ComposerTargetRequest};

    let root = TempRoot::new("cohub-composer-history-registration");
    root.touch("old-address-history");
    root.touch("settled-address-prompts");
    root.write(
        "cohub_history.mjs",
        include_bytes!("../../../../test-support/fixtures/cohub/address_history.py"),
    );
    root.write(
        "cohub_rpc.mjs",
        include_bytes!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    );
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-composer-history-registration".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let request = ComposerTargetRequest {
        runtime_id: "cohub-1".into(),
        conversation_id: Some("cohub-1:space/session".into()),
    };
    execute(Command::OpenConversation {
        runtime_id: request.runtime_id.clone(),
        conversation_id: request.conversation_id.clone().unwrap(),
    })
    .unwrap();
    let old = execute(Command::ReadComposerTargetBasis {
        request: request.clone(),
        choices: Some(ComposerTargetChoices {
            runtime_id: Some("cohub-1#claude@rt-old".into()),
            choice_edited: true,
            ..Default::default()
        }),
    })
    .err()
    .expect("explicit stale registration must fail");
    assert_eq!(old.code, "cohub_registration_mismatch");
    let Response::ReadComposerTargetBasis(basis) = execute(Command::ReadComposerTargetBasis {
        request,
        choices: None,
    })
    .unwrap() else {
        panic!("composer basis");
    };
    assert_eq!(basis.input.runtime_id, agent.id);
    assert_eq!(basis.default_runtime_id, agent.id);
    let sent = execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "cohub-1".into(),
        conversation_id: "cohub-1:space/session".into(),
        target_runtime_id: basis.input.runtime_id,
        selection: Some(crate::ModelSelection::Native {
            provider_id: None,
            model_id: "matrix-model".into(),
        }),
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: "Synthetic address prompt".into(),
            effort: None,
            permission_mode: Some("read_only".into()),
            attachments: vec![],
        },
    })
    .unwrap();
    assert!(matches!(sent, Response::SendTurn(_)));
    let prompts = fs::read_to_string(root.join("address-prompts.jsonl")).unwrap();
    let prompt: serde_json::Value = serde_json::from_str(&prompts).unwrap();
    assert_eq!(prompt["harness"], "claude");
    assert_eq!(prompt["space"], "space");
    assert_eq!(prompt["approvalMode"], "read_only");
}

#[test]
fn cohub_composer_reports_a_harness_removed_from_the_same_registration() {
    use velune_application_api::{ComposerTargetChoices, ComposerTargetRequest};

    let root = TempRoot::new("cohub-composer-removed-harness");
    root.write(
        "cohub_history.mjs",
        include_bytes!("../../../../test-support/fixtures/cohub/address_history.py"),
    );
    let view = ClientViewId("cohub-composer-removed-harness".into());
    let app = open_cohub_agent_fixture(&root);
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    app.close(false).unwrap();
    root.touch("removed-address-harness");
    let app = open_cohub_agent_fixture(&root);
    let execute = |command| app.execute(view.clone(), command);
    execute(Command::ReadConfiguration).unwrap();
    let request = ComposerTargetRequest {
        runtime_id: "cohub-1".into(),
        conversation_id: Some("cohub-1:space/session".into()),
    };
    let error = execute(Command::ReadComposerTargetBasis {
        request,
        choices: Some(ComposerTargetChoices {
            runtime_id: Some(agent.id),
            choice_edited: true,
            ..Default::default()
        }),
    })
    .err()
    .expect("the stored import cannot run a harness removed from its Space");
    assert_eq!(error.code, "cohub_registration_mismatch");
    assert_eq!(error.class(), FailureClass::Stale);
    for detail in ["Test Space", "rt-9", "claude", "刷新"] {
        assert!(
            error.message.contains(detail),
            "missing {detail} from {error}"
        );
    }
}
