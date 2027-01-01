#[path = "target_tests.rs"]
mod target_tests;

use super::*;
use velune_agent_runtime::{
    creation::{DataRetention, Retained},
    projects::{CohubSpaceRuntime, NativeProject, NativeProjectKind, ProjectListing},
};
use velune_test_support::TempRoot;

fn space(id: &str, name: &str, runtime: impl Into<Option<CohubSpaceRuntime>>) -> NativeProject {
    NativeProject {
        id: id.into(),
        name: name.into(),
        roots: Vec::new(),
        kind: NativeProjectKind::CohubSpace {
            slug: None,
            is_default: id == "home",
            runtime: runtime.into(),
        },
    }
}

fn local(runtime_id: &str, connected: bool) -> CohubSpaceRuntime {
    CohubSpaceRuntime::Local {
        connected,
        harnesses: Some(vec!["claude".into()]),
        runtime_id: runtime_id.into(),
        approval_modes: BTreeMap::from([(
            "claude".into(),
            vec!["inherit".into(), "auto".into(), "read_only".into()],
        )]),
    }
}

fn store_listing(core: &mut CoreRuntime, projects: Vec<NativeProject>) {
    let cohub = core
        .resolve_runtime_address("cohub-1")
        .configured_instance()
        .unwrap()
        .clone();
    let source = core.runtime_source_key(&cohub).unwrap();
    let listing = ProjectListing {
        cohub_account: None,
        default_project_id: Some("home".into()),
        active_conversation_ids: Vec::new(),
        projects,
        assignments: BTreeMap::new(),
        conversations: Vec::new(),
    };
    core.store_native_projects(
        source,
        Retained::from_parts(listing, DataRetention::default()),
        false,
    )
    .unwrap();
}

#[test]
fn a_space_runtime_is_an_environment_whose_harnesses_are_imported_as_agents() {
    let root = TempRoot::new("cohub-agents");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.upsert_runtime(RuntimeInstance {
        enabled: true,
        id: "cohub-1".into(),
        name: "Cohub".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), "/synthetic/node".into()),
        ]),
    })
    .unwrap();
    let mut runtime = local("rt-9", true);
    let CohubSpaceRuntime::Local {
        harnesses: Some(harnesses),
        ..
    } = &mut runtime
    else {
        unreachable!()
    };
    harnesses.push("workbuddy".into());
    store_listing(
        core,
        vec![
            space("home", "Home", None),
            space("yuan", "yuan", runtime.clone()),
            space("other", "zeta", runtime),
        ],
    );

    let environments = core.cohub_environment_summaries();
    assert_eq!(environments.len(), 1);
    assert_eq!(environments[0].id, "cohub-1@rt-9");
    assert_eq!(
        environments[0].kind,
        api::RuntimeEnvironmentKind::CohubRuntime
    );
    assert!(!environments[0].capabilities.process_execution);
    assert!(core.cohub_agents().is_empty());
    let candidates = core.discover_agent_harnesses("cohub-1@rt-9").unwrap();
    let ids: Vec<_> = candidates.iter().map(|c| c.harness.id.as_str()).collect();
    assert_eq!(ids, ["cohub-1#claude@rt-9", "cohub-1#workbuddy@rt-9"]);
    assert!(
        candidates
            .iter()
            .all(|c| c.supported && !c.already_configured)
    );
    assert!(
        core.cohub_send_route("cohub-1#claude@rt-9")
            .unwrap_err()
            .to_string()
            .contains("尚未导入")
    );

    core.save_agent_harness(candidates[0].harness.clone())
        .unwrap();
    let agents = core.cohub_agents();
    assert_eq!(agents.len(), 1);
    let agent = &agents[0];
    assert_eq!(agent.id, "cohub-1#claude@rt-9");
    assert_eq!(agent.name, "Claude Code（Cohub yuan 等 2 个 Space）");
    assert!(agent.enabled);
    let public = core.public_runtime_instances();
    assert!(public.iter().any(|item| item.id == agent.id));
    assert!(public.iter().all(|item| {
        !item
            .settings
            .contains_key(velune_application_api::COHUB_RUNTIME_AGENTS_SETTING)
    }));
    assert!(core.discover_agent_harnesses("cohub-1@rt-9").unwrap()[0].already_configured);
    let harnesses = core.cohub_harness_summaries();
    assert!(matches!(
        &harnesses[0].runtime_binding,
        api::AgentHarnessBindingSummary::Bound { runtime_id, .. } if runtime_id == "cohub-1@rt-9"
    ));
    assert!(core.cohub_send_route(&agent.id).unwrap().is_some());

    let mut account = core
        .resolve_runtime_address("cohub-1")
        .configured_instance()
        .unwrap()
        .clone();
    account
        .settings
        .remove(velune_application_api::COHUB_RUNTIME_AGENTS_SETTING);
    account.name = "Cohub 账号".into();
    core.upsert_runtime(account).unwrap();
    assert_eq!(core.cohub_agents().len(), 1);

    let parsed = CohubAgent::parse(&agent.id).unwrap();
    let PermissionOptions::Known { modes } =
        core.cohub_agent_permission_options(&parsed, Some("yuan"))
    else {
        panic!("known permissions")
    };
    let modes: Vec<_> = modes.into_iter().map(|mode| mode.id).collect();
    assert_eq!(modes, ["auto", "read_only"]);
    assert!(!core.cohub_agent_has_space(&parsed, "home"));

    let mut disabled = agent.clone();
    disabled.enabled = false;
    core.upsert_runtime(disabled).unwrap();
    assert!(!core.cohub_agents()[0].enabled);
    assert!(core.cohub_send_route(&agent.id).is_err());

    store_listing(core, vec![space("home", "Home", None)]);
    let environments = core.cohub_environment_summaries();
    assert_eq!(environments.len(), 1);
    assert_eq!(environments[0].name, "Cohub yuan 等 2 个 Space（离线）");
    assert_eq!(
        core.cohub_agents()[0].name,
        "Claude Code（Cohub yuan 等 2 个 Space）"
    );

    for (id, code) in [
        ("cohub-1#codex@rt-0", "cohub_agent_not_imported"),
        ("missing#codex@rt-0", "cohub_account_missing"),
    ] {
        let Err(RuntimeError::Contract(failure)) =
            core.resolve_runtime_address(id).require_available()
        else {
            panic!("expected unavailable Cohub agent {id}");
        };
        assert_eq!(failure.code, code);
        let (name, details) = failure.message.split_once("（实例 ID：").unwrap();
        assert!(name.contains("Codex（Cohub）"));
        let address = CohubAgent::parse(id).unwrap();
        assert_eq!(details, format!("{}，注册号：rt-0）", address.instance_id));
    }

    core.delete_agent_harness(&agent.id).unwrap();
    assert!(core.cohub_agents().is_empty());
    assert!(core.cohub_environment_summaries().is_empty());
    assert!(core.read_agent_runtime("cohub-1@rt-9").is_err());
    assert!(core.delete_agent_harness("cohub-1@rt-9").is_err());
    assert!(
        core.upsert_agent_runtime(crate::config::AgentRuntime {
            id: "cohub-1@rt-9".into(),
            name: "Cohub".into(),
            spec: api::RuntimeEnvironmentSpec::CohubRuntime {
                instance_id: "cohub-1".into(),
                runtime_id: "rt-9".into(),
            },
            environment_settings: Default::default(),
            built_in: false,
            enabled: true,
        })
        .is_err()
    );
    assert!(
        core.save_agent_harness(candidates[1].harness.clone())
            .is_err()
    );
}
