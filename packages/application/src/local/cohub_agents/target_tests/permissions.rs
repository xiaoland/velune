use super::*;

#[test]
fn cohub_permissions_distinguish_unavailable_from_default_only() {
    use crate::FailureClass;

    let root = TempRoot::new("cohub-permission-states");
    let mut app = fixture(&root);
    let mut account = app
        .runtime
        .runtime_instances
        .iter()
        .find(|runtime| runtime.id == ACCOUNT)
        .unwrap()
        .clone();
    account.settings.insert(
        "nodeBinary".into(),
        root.executable("python-node", velune_test_support::COHUB_PYTHON_NODE)
            .to_string_lossy()
            .into_owned(),
    );
    account.settings.insert(
        "agentDir".into(),
        root.dir("cohub-home").to_string_lossy().into_owned(),
    );
    root.write(
        "resources/cohub_history.mjs",
        include_str!("../../../../../test-support/fixtures/cohub/address_history.py"),
    );
    root.write(
        "resources/cohub_rpc.mjs",
        include_str!("../../../../../test-support/fixtures/cohub/address_rpc.py"),
    );
    app.runtime.upsert_runtime(account.clone()).unwrap();
    let agent = import(&mut app, "registration-current");
    let conversation = format!("{ACCOUNT}:space/session");
    app.runtime
        .open_conversation(ACCOUNT, &conversation)
        .unwrap();
    let observe = |app: &mut Application, runtime| {
        let source = app.runtime.runtime_source_key(&account).unwrap();
        app.runtime
            .store_native_projects(
                source,
                Retained::from_parts(
                    ProjectListing {
                        cohub_account: None,
                        projects: vec![space("space", "Test Space", runtime)],
                        assignments: BTreeMap::new(),
                        conversations: vec![],
                        default_project_id: Some("space".into()),
                        active_conversation_ids: vec![],
                    },
                    DataRetention::default(),
                ),
                false,
            )
            .unwrap();
    };
    observe(&mut app, local("registration-current", true));
    let prepare = |app: &mut Application| {
        let Response::ReadComposerOwner(owner) = execute(app, Command::ReadComposerOwner).unwrap()
        else {
            panic!("composer owner response")
        };
        execute(
            app,
            Command::ReadComposerTargetBasis {
                request: ComposerTargetRequest {
                    runtime_id: ACCOUNT.into(),
                    conversation_id: Some(conversation.clone()),
                },
                choices: Some(ComposerTargetChoices {
                    runtime_id: Some(agent.clone()),
                    runtime_owner_id: Some(owner),
                    choice_edited: true,
                    ..Default::default()
                }),
            },
        )
    };
    let earlier = match prepare(&mut app).unwrap() {
        Response::ReadComposerTargetBasis(basis) => {
            velune_application_api::resolve_next_turn(basis.input).permission_modes[0]
                .id
                .clone()
        }
        _ => panic!("composer basis response"),
    };
    let mut missing = local("registration-current", true);
    let CohubSpaceRuntime::Local { approval_modes, .. } = &mut missing else {
        unreachable!()
    };
    approval_modes.clear();
    for (observation, code) in [
        (None, "cohub_capabilities_unobserved"),
        (
            Some(local("registration-current", false)),
            "cohub_runtime_offline",
        ),
        (Some(missing), "cohub_capabilities_unreported"),
        (
            Some(CohubSpaceRuntime::Unavailable {
                reason: CohubSpaceRuntimeReadFailure::AccessDenied,
            }),
            "cohub_capabilities_space_access_denied",
        ),
        (
            Some(CohubSpaceRuntime::Cloud),
            "cohub_capabilities_space_unbound",
        ),
    ] {
        app.runtime.discard_runtime_source_caches(ACCOUNT);
        if let Some(observation) = observation {
            observe(&mut app, observation);
        }
        let Response::ReadComposerTargetBasis(basis) = prepare(&mut app).unwrap() else {
            panic!("composer basis response");
        };
        let next = velune_application_api::resolve_next_turn(basis.input);
        let Some(PermissionOptions::Unknown { cause }) = next.permission_options else {
            panic!("composer must preserve the missing observation");
        };
        assert!(next.permission_modes.is_empty());
        assert_eq!(cause.class(), FailureClass::Unavailable);
        assert_eq!(cause.code, code);
        let core = &app.runtime;
        let (configured, agent) = core
            .resolve_runtime_address(&agent)
            .require_available()
            .unwrap()
            .into_execution();
        assert!(
            core.validate_permission_in_space(
                configured.instance(),
                agent.as_ref(),
                Some("space"),
                Some(&earlier)
            )
            .is_ok()
        );
        assert!(
            core.validate_permission_in_space(
                configured.instance(),
                agent.as_ref(),
                Some("space"),
                None
            )
            .is_ok()
        );
    }
    let mut default_only = local("registration-current", true);
    let CohubSpaceRuntime::Local { approval_modes, .. } = &mut default_only else {
        unreachable!()
    };
    approval_modes.insert("claude".into(), vec![]);
    observe(&mut app, default_only);
    let Response::ReadComposerTargetBasis(basis) = prepare(&mut app).unwrap() else {
        panic!("composer basis response");
    };
    let next = velune_application_api::resolve_next_turn(basis.input);
    assert_eq!(
        next.permission_options,
        Some(PermissionOptions::Known { modes: vec![] })
    );
    assert!(next.permission_modes.is_empty());
}

#[test]
fn cohub_permission_matrix_names_five_execution_targets() {
    let root = TempRoot::new("cohub-permission-matrix");
    let mut app = fixture(&root);
    let imported = import(&mut app, "registration-current");
    for (id, kind) in [
        ("codex", RuntimeKind::Codex166),
        ("claude", RuntimeKind::ClaudeCode),
        ("pi", RuntimeKind::Pi),
    ] {
        app.runtime
            .upsert_runtime(RuntimeInstance {
                id: id.into(),
                name: format!("Matrix {id}"),
                enabled: true,
                type_id: kind,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), "/usr/bin/false".into()),
                    ("nodeBinary".into(), "/usr/bin/false".into()),
                    (
                        "agentDir".into(),
                        root.dir(id).to_string_lossy().into_owned(),
                    ),
                ]),
            })
            .unwrap();
    }
    let mut failures = Vec::new();
    for id in ["codex", "claude", "pi", ACCOUNT, imported.as_str()] {
        let Response::ReadComposerTargetBasis(basis) = execute(
            &mut app,
            Command::ReadComposerTargetBasis {
                request: ComposerTargetRequest {
                    runtime_id: id.into(),
                    conversation_id: None,
                },
                choices: None,
            },
        )
        .unwrap() else {
            panic!("composer basis response");
        };
        let next = velune_application_api::resolve_next_turn(basis.input);
        let core = &app.runtime;
        let target = core
            .resolve_runtime_address(id)
            .require_available()
            .unwrap();
        let name = core.project_runtime_target(&target).name.clone();
        let (configured, agent) = target.into_execution();
        let validate = |mode: &str| {
            let space = agent
                .as_ref()
                .map(|agent| {
                    core.resolve_cohub_agent_space(configured.instance(), agent, None, None)
                })
                .transpose()?;
            core.validate_permission_in_space(
                configured.instance(),
                agent.as_ref(),
                space.as_deref(),
                Some(mode),
            )
        };
        for mode in &next.permission_modes {
            assert!(
                validate(&mode.id).is_ok(),
                "offered permission was rejected for {id}"
            );
        }
        let unknown = "synthetic-unknown-mode";
        let error = Failure::from(validate(unknown).expect_err("unsupported mode was accepted"));
        if !error.message.contains(&name)
            || !error.message.contains(id)
            || !error.message.contains(unknown)
            || !next
                .permission_modes
                .iter()
                .all(|mode| error.message.contains(&mode.label) && error.message.contains(&mode.id))
            || (next.permission_modes.is_empty() && !error.message.contains("代理默认"))
        {
            failures.push(id);
        }
    }
    assert!(
        failures.is_empty(),
        "permission rejection lacked details for {failures:?}"
    );
}
