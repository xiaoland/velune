use super::*;

#[test]
fn a_project_is_offered_only_in_the_environment_that_holds_its_directory() {
    let root = TempRoot::new("filed-remote-project");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let project = root.dir("local-project").display().to_string();
    core.bind_projects("mac").unwrap();
    let remote = ssh_environment(&root, "ssh");
    core.upsert_agent_runtime(remote.clone()).unwrap();
    let program = root.path().join("claude").display().to_string();
    for (id, environment) in [
        ("local-agent", LOCAL_RUNTIME_ID),
        ("ssh-agent", remote.id.as_str()),
    ] {
        core.upsert_agent_harness(harness(
            id,
            environment,
            HarnessHomePolicy::Managed,
            program.clone(),
        ))
        .unwrap();
    }

    use velune_application_api::{
        ProjectLibraryEdit, ProjectLibraryOperation as Op, ProjectLibraryResult as Reply,
        ProjectLocationInput,
    };
    let Reply::Folders { children, .. } = core
        .manage_project_library(Op::BrowseFolders {
            environment_id: LOCAL_RUNTIME_ID.into(),
            path: Some(root.path().display().to_string()),
        })
        .unwrap()
    else {
        panic!("expected folder listing")
    };
    let selected = children.into_iter().find(|path| path == &project).unwrap();
    let Reply::ConfirmedLocation { location } = core
        .manage_project_library(Op::ConfirmLocation {
            input: ProjectLocationInput::Directory {
                runtime_id: "local-agent".into(),
                path: selected,
            },
        })
        .unwrap()
    else {
        panic!("expected confirmed directory")
    };
    let Reply::Library {
        selected_project_id,
        ..
    } = core
        .manage_project_library(Op::Edit {
            revision: core.project_library().revision,
            edit: ProjectLibraryEdit::Create {
                name: "Local project".into(),
                location: Some(location),
                match_clues: false,
            },
        })
        .unwrap()
    else {
        panic!("expected project library")
    };

    let suggestions = core.working_directory_projects();
    assert_eq!(
        suggestions["local-agent"][0].project,
        selected_project_id.unwrap()
    );
    assert!(suggestions["ssh-agent"].is_empty());
    assert_eq!(suggestions["local-agent"][0].directories, [project]);
}

#[cfg(unix)]
#[test]
fn composer_reads_quota_from_the_bound_guest_home_and_discards_it_on_rebind() {
    use crate::{ComposerQuotaContext, QuotaFreshness, QuotaOrigin};

    let root = TempRoot::new("composer-guest-quota");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let ssh = root.executable(
        "ssh",
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 1 ]; do shift; done
export HOME=/unexpected-home ANTHROPIC_API_KEY=unrelated LANG=C
exec /bin/sh -c "$1"
"#,
    );
    let mut environment = ssh_environment(&root, "quota-guest");
    let RuntimeEnvironmentSpec::Ssh {
        binary,
        managed_home_root,
        ..
    } = &mut environment.spec
    else {
        unreachable!()
    };
    *binary = ssh.display().to_string();
    *managed_home_root = Some(root.dir("managed").display().to_string());
    environment.environment_settings.timezone = Some("Asia/Seoul".into());
    environment.environment_settings.locale = Some("ko_KR.UTF-8".into());
    core.upsert_agent_runtime(environment.clone()).unwrap();

    let cli = root.executable(
        "claude",
        r#"#!/bin/sh
set -eu
[ "$1" = -p ]
[ "${ANTHROPIC_API_KEY-unset}" = unset ]
[ "$TZ" = Asia/Seoul ] && [ "$LANG" = ko_KR.UTF-8 ] && [ "$LC_ALL" = ko_KR.UTF-8 ]
[ "$CLAUDE_CONFIG_DIR" = "$HOME/.claude" ]
mode=$(cat "$CLAUDE_CONFIG_DIR/quota")
[ "$2" = --input-format ] && [ "$3" = stream-json ]
IFS= read -r request
[ "$request" = '{"type":"control_request","request_id":"quota","request":{"subtype":"get_usage","skip_behaviors":true}}' ]
if IFS= read -r extra; then exit 1; fi
if [ "$mode" = existing ]; then
    printf '{"type":"control_response","response":{"subtype":"success","request_id":"quota","response":{"rate_limits_available":true,"session":{"total_cost_usd":0,"model_usage":{}},"rate_limits":{"five_hour":{"utilization":43,"resets_at":null}}}}}\n'
else
    printf '{"type":"control_response","response":{"subtype":"success","request_id":"quota","response":{"rate_limits_available":true,"session":{"total_cost_usd":0,"model_usage":{}},"rate_limits":{"five_hour":{"utilization":17,"resets_at":"2031-04-03T19:00:00+09:00"}}}}}\n'
fi
"#,
    );
    let mut entry = harness(
        "quota",
        &environment.id,
        HarnessHomePolicy::Managed,
        cli.display().to_string(),
    );
    core.upsert_agent_harness(entry.clone()).unwrap();
    let runtime = core
        .resolve_runtime_address(&entry.id)
        .configured_instance()
        .unwrap();
    let location = core.execution_context(runtime).unwrap();
    fs::create_dir_all(&location.agent_dir).unwrap();
    fs::write(location.agent_dir.join("quota"), "managed").unwrap();

    let source = ComposerQuotaContext {
        runtime_id: entry.id.clone(),
        conversation_id: None,
        selection: None,
    };
    let read = |core: &CoreRuntime| {
        let mut quota = core
            .composer_quota(source.clone(), false)
            .unwrap()
            .remove(0);
        if quota.observation.refreshing {
            core.runtime_quota.wait_for_refresh(&source.runtime_id);
            quota = core
                .composer_quota(source.clone(), false)
                .unwrap()
                .remove(0);
        }
        assert!(!quota.observation.refreshing);
        quota
    };
    let first = read(core);
    assert!(matches!(first.origin, QuotaOrigin::RuntimeLogin));
    assert!(matches!(first.observation.freshness, QuotaFreshness::Fresh));
    assert_eq!(first.observation.windows[0].used_percent, 17.0);
    assert_eq!(
        first.observation.windows[0].reset_at_ms,
        Some(
            chrono::DateTime::parse_from_rfc3339("2031-04-03T10:00:00Z")
                .unwrap()
                .timestamp_millis()
        ),
    );

    let topic = core
        .data_changes
        .changes_since(&[velune_application_api::DataCursor {
            topic: velune_application_api::DataTopic::ProviderQuota,
            cursor: 0,
        }]);
    fs::write(location.agent_dir.join("quota"), "existing").unwrap();
    let pending = core.composer_quota(source.clone(), true).unwrap().remove(0);
    assert!(pending.observation.refreshing);
    assert_eq!(pending.observation.windows[0].used_percent, 17.0);
    core.runtime_quota.wait_for_refresh(&source.runtime_id);
    assert_eq!(
        core.data_changes.changes_since(&topic).len(),
        1,
        "the same change feed that updates the open quota panel must wake on completion"
    );
    assert_eq!(read(core).observation.windows[0].used_percent, 43.0);

    let home = root.dir("existing");
    let config = root.dir("existing/.claude");
    fs::write(config.join("quota"), "existing").unwrap();
    entry.runtime_binding = HarnessRuntimeBinding::Bound {
        runtime_id: environment.id.clone(),
        home: HarnessHomePolicy::Existing {
            path: home.display().to_string(),
        },
    };
    entry
        .settings
        .insert("agentDir".into(), config.display().to_string());
    core.upsert_agent_harness(entry.clone()).unwrap();
    let second = read(core);
    assert!(matches!(
        second.observation.freshness,
        QuotaFreshness::Fresh
    ));
    assert_eq!(second.observation.windows[0].used_percent, 43.0);
    assert!(second.observation.windows[0].reset_at_ms.is_none());

    let missing = root.path().join("missing");
    entry
        .settings
        .insert("agentDir".into(), missing.display().to_string());
    core.upsert_agent_harness(entry).unwrap();
    let failure = read(core);
    assert!(matches!(
        failure.observation.freshness,
        QuotaFreshness::Unknown
    ));
    assert!(failure.observation.windows.is_empty());
    assert!(failure.observation.problem.is_some());
    assert!(!missing.exists());
}

#[test]
fn built_in_local_and_referenced_environments_are_protected_and_crud_survives_reopen() {
    let root = TempRoot::new("environment-crud");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let local = core.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap();
    assert!(local.built_in);
    assert_eq!(local.spec, RuntimeEnvironmentSpec::Local);

    let environment = ssh_environment(&root, "shared-ssh");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let mut disabled = harness(
        "disabled",
        &environment.id,
        HarnessHomePolicy::Managed,
        "/remote/bin/claude".into(),
    );
    disabled.enabled = false;
    core.upsert_agent_harness(disabled.clone()).unwrap();
    let initial = config_bytes(core);

    let mut local_edit = local.clone();
    local_edit.spec = environment.spec.clone();
    assert!(core.upsert_agent_runtime(local_edit).is_err());
    assert!(core.delete_agent_runtime(LOCAL_RUNTIME_ID).is_err());
    assert!(core.delete_agent_runtime(&environment.id).is_err());
    assert_eq!(config_bytes(core), initial);

    let mut renamed = environment;
    renamed.name = "Renamed environment".into();
    core.upsert_agent_runtime(renamed.clone()).unwrap();
    drop(app);

    let mut app = open(&root);
    let core = &mut app.runtime;
    assert_eq!(core.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap(), local);
    assert_eq!(core.read_agent_runtime(&renamed.id).unwrap(), renamed);
    assert_eq!(core.list_agent_harnesses(), vec![disabled.clone()]);
    assert_eq!(core.list_agent_runtimes().len(), 2);

    core.delete_agent_harness(&disabled.id).unwrap();
    core.delete_agent_runtime(&renamed.id).unwrap();
    drop(app);

    let app = open(&root);
    assert_eq!(app.runtime.list_agent_runtimes(), vec![local]);
    assert!(app.runtime.list_agent_harnesses().is_empty());
}

#[test]
fn disabling_an_environment_blocks_new_execution_and_probing_then_restores_config_bytes() {
    let root = TempRoot::new("environment-disable");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let environment = ssh_environment(&root, "disabled-ssh");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let agent = harness(
        "environment-agent",
        &environment.id,
        HarnessHomePolicy::Managed,
        "/remote/bin/claude".into(),
    );
    core.upsert_agent_harness(agent.clone()).unwrap();
    core.select_runtime(agent.id.clone()).unwrap();
    let before = config_bytes(core);
    assert!(
        core.resolve_runtime_address(&agent.id)
            .require_available()
            .is_ok()
    );
    let runtime = core
        .resolve_runtime_address(&agent.id)
        .configured_instance()
        .unwrap()
        .clone();
    let captured = core.capture_session_execution(&runtime).unwrap();
    core.session.install_execution(
        ActiveState::Empty,
        execution::SessionExecution::native(runtime).with_capture(captured),
    );
    core.session.pi_edit_advancing = true;
    assert!(core.session.executing());
    core.environment_health.borrow_mut().insert(
        environment.id.clone(),
        velune_application_api::RuntimeHealth {
            lifecycle_state: velune_application_api::RuntimeLifecycleState::Running,
            compute_profile: None,
            capabilities: velune_application_api::RuntimeCapabilitiesSummary {
                process_execution: true,
                native_file_access: true,
                workspace_paths: velune_application_api::WorkspacePaths::Posix,
                probe_environment: true,
                interactive_stdio: true,
                supports_proxy: false,
                supports_timezone: false,
                supports_locale: false,
                restart_environment: true,
                resize_compute: false,
                hosting_mode: velune_application_api::RuntimeHostingMode::OpenHost,
                start_environment: true,
                stop_environment: true,
                environment_to_host_loopback:
                    velune_application_api::EnvironmentToHostLoopback::Unsupported,
                host_to_environment_ports:
                    velune_application_api::HostToEnvironmentPorts::Unsupported,
                external_activity_observation: false,
            },
            connection: velune_application_api::RuntimeHealthCheck::Available,
            bootstrap: velune_application_api::RuntimeHealthCheck::Available,
            resources: velune_application_api::RuntimeHealthCheck::Available,
            cage_agent: velune_application_api::RuntimeHealthCheck::Unsupported {
                reason: "fixture".into(),
            },
            cage_status: None,
        },
    );

    let mut disabled = environment.clone();
    disabled.enabled = false;
    assert!(
        core.prepare_list_refresh(crate::local::list_refresh::ListWant::Page)
            .scans()
            .contains(&(agent.id.clone(), false)),
        "an enabled agent in an enabled environment remains part of background history reads",
    );
    assert!(
        core.agent_harness_catalog()
            .harnesses
            .iter()
            .find(|entry| entry.id == agent.id)
            .is_some_and(|entry| entry.execution_enabled),
        "clients consume the shared execution availability instead of re-deriving it",
    );
    core.upsert_agent_runtime(disabled.clone()).unwrap();
    assert!(
        !core
            .prepare_list_refresh(crate::local::list_refresh::ListWant::Page)
            .scans()
            .contains(&(agent.id.clone(), false)),
        "a disabled environment must stop background history reads before they connect",
    );
    assert!(
        core.agent_harness_catalog()
            .harnesses
            .iter()
            .find(|entry| entry.id == agent.id)
            .is_some_and(|entry| !entry.execution_enabled),
        "a disabled environment marks the bound agent unavailable in the shared catalog",
    );
    let snapshot = core.list().unwrap();
    assert_eq!(
        snapshot.selected_runtime_instance_id.as_deref(),
        Some(agent.id.as_str()),
        "a disabled environment must keep the user's selected agent instead of silently switching it",
    );
    assert!(
        snapshot
            .runtime_availability
            .get(&agent.id)
            .is_some_and(
                |availability| !availability.execution_enabled && !availability.environment_enabled
            ),
        "connected clients receive the environment availability change in the configuration snapshot",
    );
    assert!(
        core.environment_health
            .borrow()
            .get(&environment.id)
            .is_some_and(|health| health.lifecycle_state
                == velune_application_api::RuntimeLifecycleState::Running),
        "toggling availability must retain the last known running state so it can still be stopped",
    );
    assert!(
        core.session.configuration_changed,
        "the live turn keeps its captured connection until it finishes",
    );
    assert!(core.session.executing());
    let error = match core.resolve_runtime_address(&agent.id).require_available() {
        Err(error) => error,
        Ok(_) => panic!("disabled environment remained available for a new turn"),
    };
    assert!(error.to_string().contains("运行环境"));
    assert!(
        core.prepare_environment_probe(&environment.id, None)
            .is_err()
    );
    assert!(
        core.prepare_workspace_work(crate::Command::ListRuntimeWorkspaces {
            runtime_id: environment.id.clone(),
        })
        .is_err()
    );
    assert!(
        core.runtime_models_for(&agent.id, None, None, None)
            .is_err()
    );

    let mut local = core.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap();
    local.enabled = false;
    assert!(core.upsert_agent_runtime(local).is_err());
    core.upsert_agent_runtime(environment).unwrap();
    assert_eq!(
        config_bytes(core),
        before,
        "re-enabling must restore the exact environment configuration",
    );
    assert!(
        core.resolve_runtime_address(&agent.id)
            .require_available()
            .is_ok()
    );
    assert!(
        core.list()
            .unwrap()
            .runtime_availability
            .get(&agent.id)
            .is_some_and(|availability| availability.execution_enabled),
        "re-enabling the environment is visible in the same configuration snapshot",
    );
}

#[test]
fn paths_are_validated_on_the_machine_that_owns_them_before_persistence() {
    let root = TempRoot::new("environment-paths");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let environment = ssh_environment(&root, "ssh-paths");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let initial = config_bytes(core);

    for (binary_path, home_root, resources) in [
        ("relative/ssh", "/guest/homes", "/guest/helpers"),
        ("", r"C:\guest\homes", "/guest/helpers"),
        ("", "/guest/homes", "relative/helpers"),
        ("", "/guest/homes", "/guest/helpers\0suffix"),
    ] {
        let mut invalid = environment.clone();
        let RuntimeEnvironmentSpec::Ssh {
            binary,
            managed_home_root,
            remote_resources_directory,
            ..
        } = &mut invalid.spec
        else {
            unreachable!();
        };
        if !binary_path.is_empty() {
            *binary = binary_path.into();
        }
        *managed_home_root = Some(home_root.into());
        *remote_resources_directory = Some(resources.into());
        assert!(core.upsert_agent_runtime(invalid).is_err());
    }
    let invalid_home = harness(
        "bad-home",
        &environment.id,
        HarnessHomePolicy::Existing {
            path: r"C:\guest\home".into(),
        },
        "/guest/bin/claude".into(),
    );
    assert!(core.upsert_agent_harness(invalid_home).is_err());
    let missing_environment = harness(
        "missing-environment",
        "missing-environment",
        HarnessHomePolicy::Managed,
        "/guest/bin/claude".into(),
    );
    assert!(core.upsert_agent_harness(missing_environment).is_err());
    assert_eq!(
        core.read_agent_runtime(&environment.id).unwrap(),
        environment
    );
    assert_eq!(config_bytes(core), initial);

    let valid = harness(
        "guest-paths",
        &environment.id,
        HarnessHomePolicy::Managed,
        "/guest/bin/claude".into(),
    );
    let id = valid.id.clone();
    core.upsert_agent_harness(valid).unwrap();
    let context = core
        .execution_context(
            core.resolve_runtime_address(&id)
                .configured_instance()
                .unwrap(),
        )
        .unwrap();
    assert!(matches!(context.target, ExecutionTarget::Ssh(_)));
    assert!(
        context
            .agent_dir
            .to_string_lossy()
            .starts_with("/remote/homes/")
    );
    assert!(context.agent_dir.to_string_lossy().ends_with("/.claude"));
    assert!(
        context
            .projection
            .to_string_lossy()
            .starts_with("/remote/helpers/runtime-projections/")
    );
    assert!(!core.options.home_directory.join("runtime-homes").exists());

    let saved = config_bytes(core);
    let mut invalidated_binding = environment.clone();
    let RuntimeEnvironmentSpec::Ssh {
        managed_home_root, ..
    } = &mut invalidated_binding.spec
    else {
        unreachable!();
    };
    *managed_home_root = None;
    assert!(core.upsert_agent_runtime(invalidated_binding).is_err());
    assert_eq!(
        core.read_agent_runtime(&environment.id).unwrap(),
        environment
    );
    assert_eq!(config_bytes(core), saved);
}

#[test]
fn runtime_selection_intent_and_shared_edit_preserve_active_execution_configuration() {
    let root = TempRoot::new("environment-shared-edit");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut environment = ssh_environment(&root, "shared");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    for id in ["first", "second"] {
        core.upsert_agent_harness(harness(
            id,
            &environment.id,
            HarnessHomePolicy::Managed,
            "/remote/bin/claude".into(),
        ))
        .unwrap();
    }
    let first = core
        .resolve_runtime_address("first")
        .configured_instance()
        .unwrap()
        .clone();
    let second = core
        .resolve_runtime_address("second")
        .configured_instance()
        .unwrap()
        .clone();
    let old_first = core.execution_context(&first).unwrap();
    let old_second = core.execution_context(&second).unwrap();
    assert_eq!(old_first.target, old_second.target);
    assert_ne!(old_first.os_home, old_second.os_home);
    assert_ne!(old_first.projection, old_second.projection);
    let sources = [&first, &second].map(|runtime| core.runtime_source_key(runtime).unwrap());
    for source in &sources {
        core.store_test_history_index(source.clone(), Vec::new())
            .unwrap();
        assert!(
            core.cached_index(
                core.resolve_runtime_address(source.runtime_id())
                    .configured_instance()
                    .unwrap()
            )
            .is_some()
        );
    }

    environment.name = "Renamed shared environment".into();
    core.upsert_agent_runtime(environment.clone()).unwrap();
    for source in &sources {
        assert!(source.is_current(core));
        assert!(
            core.cached_index(
                core.resolve_runtime_address(source.runtime_id())
                    .configured_instance()
                    .unwrap()
            )
            .is_some()
        );
    }

    let captured = core.capture_session_execution(&first).unwrap();
    core.session.install_execution(
        ActiveState::Empty,
        execution::SessionExecution::native(first.clone()).with_capture(captured),
    );
    core.session.pi_edit_advancing = true;
    assert!(core.session.executing());
    let selection = core.select_runtime("second".into()).unwrap();
    assert_eq!(
        selection.selected_runtime_instance_id.as_deref(),
        Some("second")
    );
    assert!(core.session.executing());
    let RuntimeEnvironmentSpec::Ssh {
        destination,
        remote_resources_directory,
        ..
    } = &mut environment.spec
    else {
        unreachable!();
    };
    *destination = "new.example.invalid".into();
    *remote_resources_directory = Some("/remote/new-helpers".into());
    core.upsert_agent_runtime(environment.clone()).unwrap();
    assert!(core.session.configuration_changed);
    assert!(core.delete_agent_harness("first").is_err());
    assert!(core.delete_agent_runtime(&environment.id).is_err());

    let executing = core.session.execution().unwrap();
    let still_captured = executing.captured.as_ref().unwrap();
    assert_eq!(still_captured.execution.target, old_first.target);
    assert_eq!(
        still_captured
            .execution
            .remote_resources_directory
            .as_deref(),
        Some("/remote/helpers")
    );
    let source = still_captured.source.as_ref().unwrap();
    assert!(source == &sources[0]);
    assert!(!source.is_current(core));

    for (source, old) in sources.into_iter().zip([old_first, old_second]) {
        let current = core
            .resolve_runtime_address(source.runtime_id())
            .configured_instance()
            .unwrap();
        let current = core.execution_context(current).unwrap();
        let ExecutionTarget::Ssh(ssh) = current.target else {
            panic!("shared environment was not resolved as SSH");
        };
        assert_eq!(ssh.destination, "new.example.invalid");
        assert_eq!(current.os_home, old.os_home);
        assert_eq!(current.resources.to_str().unwrap(), "/remote/new-helpers");
        assert!(!source.is_current(core));
        assert!(
            core.cached_index(
                core.resolve_runtime_address(source.runtime_id())
                    .configured_instance()
                    .unwrap()
            )
            .is_none()
        );
        assert!(core.store_test_history_index(source, Vec::new()).is_err());
    }
    core.session.pi_edit_advancing = false;
    core.session.clear_execution();
}

#[cfg(unix)]
#[test]
fn devin_composer_queries_the_selected_guest_and_drops_readings_after_rebind() {
    use crate::{ComposerQuotaContext, QuotaFreshness, QuotaOrigin};

    let root = TempRoot::new("devin-guest-quota");
    let mut app = open(&root);
    let core = &mut app.runtime;
    // Bootstrap with the real Python interpreter. The guest's helper stands
    // in for the network request and only the first login has a quota report.
    root.executable(
        "ssh",
        r#"#!/usr/bin/env python3
import os, pathlib, shlex, sys
python, *args = shlex.split(sys.argv[-1])
os.environ.update(PATH=str(pathlib.Path(__file__).parent)+":"+os.environ["PATH"],
                  XDG_DATA_HOME="/unexpected-data", HOME="/unexpected-home")
os.execv(sys.executable, [sys.executable, *args])
"#,
    );
    root.executable(
        "python3",
        r#"#!/bin/sh
set -eu
[ "$XDG_DATA_HOME" = "$HOME/.local/share" ]
cat "$XDG_DATA_HOME/devin/report"
"#,
    );
    let environment = ssh_environment(&root, "devin-guest");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let home = root.dir("selected");
    let data = root.dir("selected/.local/share/devin");
    let now = crate::local::unix_ms_now() / 1000;
    fs::write(
        data.join("report"),
        serde_json::json!({
            "dailyQuotaRemainingPercent": 62, "dailyQuotaResetAtUnix": now + 18000,
            "weeklyQuotaRemainingPercent": 21, "weeklyQuotaResetAtUnix": now + 80000
        })
        .to_string(),
    )
    .unwrap();
    let mut entry = harness(
        "devin",
        &environment.id,
        HarnessHomePolicy::Existing {
            path: home.display().to_string(),
        },
        "/usr/local/bin/devin".into(),
    );
    entry.type_id = RuntimeKind::Devin;
    core.upsert_agent_harness(entry.clone()).unwrap();
    let source = ComposerQuotaContext {
        runtime_id: entry.id.clone(),
        conversation_id: None,
        selection: None,
    };
    let read = |core: &CoreRuntime| {
        core.composer_quota(source.clone(), false).unwrap();
        core.runtime_quota.wait_for_refresh(&source.runtime_id);
        core.composer_quota(source.clone(), false)
            .unwrap()
            .remove(0)
    };
    let quota = read(core);
    assert!(matches!(quota.origin, QuotaOrigin::RuntimeLogin));
    assert!(matches!(quota.observation.freshness, QuotaFreshness::Fresh));
    assert_eq!(
        quota
            .observation
            .windows
            .iter()
            .map(|w| w.used_percent)
            .collect::<Vec<_>>(),
        [38.0, 79.0]
    );
    entry.runtime_binding = HarnessRuntimeBinding::Bound {
        runtime_id: environment.id,
        home: HarnessHomePolicy::Existing {
            path: root.dir("another").display().to_string(),
        },
    };
    core.upsert_agent_harness(entry).unwrap();
    let quota = read(core);
    assert!(matches!(
        quota.observation.freshness,
        QuotaFreshness::Unknown
    ));
    assert!(quota.observation.windows.is_empty());
}
