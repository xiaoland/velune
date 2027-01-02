use super::*;
use crate::{Application, Options, ShutdownImpact};
use velune_agent_runtime::{
    cohub::{CohubConfig, CohubOpen, CohubSession},
    execution::ExecutionTarget,
};
use velune_test_support::TempRoot;

fn app(root: &TempRoot) -> Application {
    Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap()
}

fn cloud_runtime() -> RuntimeInstance {
    RuntimeInstance {
        enabled: true,
        id: "cloud".into(),
        name: "Synthetic Cohub".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: "test".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/bin/sh".into()),
            ("nodeBinary".into(), "/bin/sh".into()),
        ]),
    }
}

fn running_cohub(root: &Path) -> ActiveState {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join("cohub_rpc.mjs"),
        r#"cd "$(dirname "$0")"
while IFS= read -r request; do
    id=$(printf '%s\n' "$request" | sed 's/.*"id":"\([^"]*\)".*/\1/')
    command=$(printf '%s\n' "$request" | sed 's/.*"type":"\([^"]*\)".*/\1/')
    printf '%s\n' "$command" >> commands
    if [ "$command" = init ]; then
        printf '%s\n' '{"type":"event","event":"snapshot","snapshot":{"nativeId":"space/record","messages":[],"executions":{"records":[],"current":null},"turnRunning":true,"activeTurnStatus":"running","queuedMessages":[{"id":"cohub-queued:server","text":"Server queue","attachments":[]}],"pendingInteractions":[{"id":"approval","kind":{"type":"approval","title":"approve","detail":"","options":[]}},{"id":"question","kind":{"type":"asyncUserInput","delivery":"conversationInput","questions":[]}}]}}'
    fi
    printf '{"type":"response","id":"%s","ok":true,"data":{}}\n' "$id"
done
"#,
    )
    .unwrap();
    let config = CohubConfig {
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.to_owned()),
        node_binary: "/bin/sh".into(),
        config_dir: None,
        resources_directory: root.to_owned(),
        endpoint: Default::default(),
    };
    ActiveState::Cohub(Box::new(
        CohubSession::open(
            &config,
            "cloud",
            CohubOpen::Draft {
                space_id: None,
                model: None,
            },
        )
        .unwrap(),
    ))
}

fn commands(root: &Path) -> String {
    std::fs::read_to_string(root.join("commands")).unwrap()
}

#[test]
fn shutdown_reports_cloud_work_queue_and_live_interactions_and_detaches() {
    let root = TempRoot::new("shutdown-cloud");
    let mut app = app(&root);
    app.runtime.session.active_state = running_cohub(&root);
    assert!(app.runtime.session.holds_host_runtime());
    for text in ["one", "two"] {
        app.runtime.queue_after_work(
            TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                source_runtime_id: "cloud".into(),
                conversation_id: "cloud:space/record".into(),
                runtime_id: "cloud".into(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: text.into(),
                    effort: None,
                    permission_mode: None,
                    attachments: vec![],
                },
            },
            None,
        );
    }
    assert_eq!(
        ShutdownImpact {
            affected_work: Vec::new(),
            ..app.shutdown_impact()
        },
        ShutdownImpact {
            stopping_work_count: 0,
            detaching_work_count: 1,
            detaching_queued_message_count: 2,
            detaching_pending_interaction_count: 1,
            ..Default::default()
        }
    );
    assert_eq!(commands(&root), "init\n");

    app.close().unwrap();

    assert_eq!(commands(&root), "init\nshutdown\n");
    assert!(crate::repository::Repository::lock_home(&root).is_ok());
}

#[test]
fn shutdown_in_mixed_sessions_refuses_then_stops_only_host_bound_work() {
    let root = TempRoot::new("shutdown-mixed");
    let mut app = app(&root);
    let cloud = root.join("cloud");
    let host_bound = root.join("host-bound");
    app.runtime.session.active_state = running_cohub(&cloud);
    assert_eq!(
        app.runtime
            .collaboration_servers(&ExecutionTarget::Local)
            .len(),
        1
    );
    app.runtime.focus_new();
    let servers = app.runtime.collaboration_servers(&ExecutionTarget::Local);
    app.runtime.session.install_execution(
        running_cohub(&host_bound),
        execution::SessionExecution::native(cloud_runtime())
            .with_collaboration(!servers.is_empty()),
    );
    assert!(!app.runtime.session.can_detach_on_shutdown());
    assert!(app.runtime.session.holds_host_runtime());
    assert_eq!(
        ShutdownImpact {
            affected_work: Vec::new(),
            ..app.shutdown_impact()
        },
        ShutdownImpact {
            stopping_work_count: 1,
            detaching_work_count: 1,
            detaching_queued_message_count: 0,
            detaching_pending_interaction_count: 1,
            ..Default::default()
        }
    );

    assert!(matches!(app.close(), Err(RuntimeError::Busy(_))));
    assert_eq!(commands(&host_bound), "init\n");
    assert_eq!(commands(&cloud), "init\n");

    app.close_stopping_work().unwrap();

    assert_eq!(commands(&host_bound), "init\ncancel\nshutdown\n");
    assert_eq!(commands(&cloud), "init\nshutdown\n");
}

#[test]
fn shutdown_treats_managed_gateway_as_host_bound() {
    let root = TempRoot::new("shutdown-gateway");
    let mut app = app(&root);
    let runtime = cloud_runtime();
    let gateway = app
        .runtime
        .gateway_launch(
            &runtime,
            GatewayConfig {
                id: "test".into(),
                name: "Test".into(),
                providers: vec![],
                routes: vec![],
            },
            BTreeMap::new(),
            None,
        )
        .start()
        .unwrap();
    app.runtime.session.install_execution(
        running_cohub(&root),
        execution::SessionExecution::managed(runtime, gateway),
    );

    assert_eq!(
        ShutdownImpact {
            affected_work: Vec::new(),
            ..app.shutdown_impact()
        },
        ShutdownImpact {
            stopping_work_count: 1,
            ..Default::default()
        }
    );
    assert!(matches!(app.close(), Err(RuntimeError::Busy(_))));
    app.close_stopping_work().unwrap();
    assert_eq!(commands(&root), "init\ncancel\nshutdown\n");
}

#[test]
fn interactive_login_allows_configuration_and_cancel_before_close() {
    use crate::{ClientViewId, Command, Response};
    let root = TempRoot::new("interactive-login");
    let mut app = app(&root);
    fs::write(root.join("pi_auth.mjs"), "IFS= read -r answer\n").unwrap();
    authentication::start(
        &mut app.runtime.authentication,
        root.path(),
        root.path(),
        authentication::Source {
            kind: "harness".into(),
            harness_type_id: "pi".into(),
            source_instance_id: None,
            provider_id: "synthetic".into(),
            settings: BTreeMap::from([("nodeBinary".into(), "/bin/sh".into())]),
        },
    )
    .unwrap();
    let view = ClientViewId("interactive-login".into());
    assert_eq!(app.shutdown_impact().stopping_work_count, 1);
    assert!(matches!(
        app.execute_command(Command::ReadConfiguration, false, &view),
        Ok(Response::ReadConfiguration(_))
    ));
    assert!(matches!(
        app.execute_command(Command::ListResourceTemplates, false, &view),
        Err(error) if error.message.contains("authentication is running")
    ));
    app.execute_command(Command::CancelAuthentication, false, &view)
        .unwrap();
    assert_eq!(app.shutdown_impact().stopping_work_count, 0);
    assert!(matches!(
        app.execute_command(Command::ListResourceTemplates, false, &view),
        Ok(Response::ListResourceTemplates(_))
    ));
    app.close().unwrap();
}

#[test]
fn shutdown_counts_and_stops_runtime_login() {
    let root = TempRoot::new("shutdown-login");
    let mut app = app(&root);
    std::fs::write(
        root.join("cohub_auth.mjs"),
        r#"printf '%s\n' '{"type":"notify","notification":{"kind":"device_code","userCode":"TEST"}}'
IFS= read -r command
"#,
    )
    .unwrap();
    app.runtime.runtime_instances.push(cloud_runtime());
    let progress = app
        .runtime
        .start_runtime_authentication("cloud".into())
        .unwrap();
    assert!(!progress.completed);
    assert_eq!(app.shutdown_impact().stopping_work_count, 1);
    assert_eq!(app.shutdown_impact().resumable_stopping_work_count, 0);
    assert!(matches!(app.close(), Err(RuntimeError::Busy(_))));
    assert_eq!(app.runtime.pending_runtime_auth.len(), 1);

    app.close_stopping_work().unwrap();

    assert!(app.runtime.pending_runtime_auth.is_empty());
    assert!(crate::repository::Repository::lock_home(&root).is_ok());
}

fn cloud_session_fixture(root: &TempRoot, running: bool) -> crate::Application {
    fs::write(
        root.join("cohub_history.mjs"),
        r#"
import json, pathlib, sys
request = json.load(sys.stdin)
native_id = "space/record"
title = {"source":"untitled"}
summary = {"id":"cloud:"+native_id,"runtimeId":"cloud","title":title}
running = pathlib.Path(__file__).with_name("cloud-running").exists()
op = request["operation"]
if op in ("read", "read_page"):
    result = {"summary":summary,"history":{"nativeId":native_id,"title":title,
        "activeTurnStatus":"running" if running else None,"messages":[]}}
    if op == "read_page":
        result["olderCursor"] = None
elif op == "list":
    result = {"projects":[],"assignments":{},"conversations":[]}
else:
    raise AssertionError(request)
print(json.dumps(result))
"#,
    )
    .unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        r#"
import json, pathlib, sys, threading, time
root = pathlib.Path(__file__).parent
def emit(frame):
    print(json.dumps(frame), flush=True)
def update(running):
    snapshot = {"nativeId":"space/record","turnRunning":running,
        "activeTurnStatus":"running" if running else None,"messages":[],"executions":{"records":[]}}
    emit({"type":"event","event":"snapshot","snapshot":snapshot})
def settle():
    while not (root / "cloud-finished").exists():
        time.sleep(.01)
    update(False)
for line in sys.stdin:
    call = json.loads(line)
    op = call["type"]
    with (root / "commands").open("a") as log: log.write(op + "\n")
    data = {}
    if op == "init":
        update((root / "cloud-running").exists())
    elif op == "send":
        update(True)
        data = {"turnId":"sent"}
    elif op != "shutdown":
        raise AssertionError(call)
    emit({"type":"response","id":call["id"],"ok":True,"data":data})
    if op == "send":
        threading.Thread(target=settle, daemon=True).start()
    if op == "shutdown":
        break
"#,
    )
    .unwrap();
    if running {
        fs::write(root.join("cloud-running"), "").unwrap();
    }
    let mut app = app(root);
    let mut runtime = cloud_runtime();
    runtime.gateway_id = "default".into();
    runtime
        .settings
        .insert("binary".into(), "/usr/bin/false".into());
    runtime
        .settings
        .insert("nodeBinary".into(), "/usr/bin/python3".into());
    runtime
        .settings
        .insert("agentDir".into(), root.to_string_lossy().into_owned());
    app.runtime.upsert_runtime(runtime).unwrap();
    app
}

const CLOUD_ID: &str = "cloud:space/record";

fn open_test_cloud(core: &mut CoreRuntime, live: bool) {
    let history = core.read_history("cloud", CLOUD_ID).unwrap();
    core.present_history(history, None);
    if live {
        core.cohub_control().unwrap();
    }
}

#[test]
fn cohub_ignores_legacy_handoffs_and_never_offers_control_release() {
    for phase in [None, Some("requested"), Some("released"), Some("damaged")] {
        let root = TempRoot::new("cohub-handoff");
        let file = root.join("conversation-handoffs.json");
        if let Some(phase) = phase {
            let bytes = if phase == "damaged" {
                b"invalid json".to_vec()
            } else {
                serde_json::to_vec(&serde_json::json!({
                    "schemaVersion": 1,
                    "holds": [{
                        "identity": {"location": {"kind":"local"}, "kind":"cohub-10",
                            "source": root.to_path_buf(), "nativeId":"space/record"},
                        "phase": phase
                    }]
                }))
                .unwrap()
            };
            fs::write(&file, bytes).unwrap();
        }
        let before = fs::read(&file).ok();
        let mut app = cloud_session_fixture(&root, false);
        let core = &mut app.runtime;
        open_test_cloud(core, true);
        let snapshot = core.snapshot_result().unwrap().snapshot.unwrap();
        assert!(snapshot.follow_up.control_handoff.is_none());
        assert!(snapshot.actions.can_send);
        assert!(!core.current_handoff_blocks_dispatch());
        assert!(!core.scheduled_handoff_blocks_dispatch(CLOUD_ID));
        core.advance_conversation_handoff().unwrap();
        assert_eq!(commands(&root), "init\n");
        for release in [true, false] {
            let error = core
                .set_conversation_handoff("cloud", CLOUD_ID, release)
                .unwrap_err();
            assert!(error.to_string().contains("Cohub 云端会话支持多端同时使用"));
        }
        assert_eq!(fs::read(&file).ok(), before);
    }
}

#[test]
fn cohub_current_send_reads_fresh_history_and_live_finish_clears_cached_activity() {
    let root = TempRoot::new("cohub-stale-list");
    let mut app = cloud_session_fixture(&root, true);
    let core = &mut app.runtime;
    open_test_cloud(core, false);
    core.elsewhere
        .note_cohub_project_activity("cloud", [CLOUD_ID], vec![CLOUD_ID.into()]);
    assert!(!core.observe_current_external_turn());
    let turn = crate::ComposedTurn {
        ignore_daily_limit: false,
        text: "Current turn".into(),
        effort: None,
        permission_mode: None,
        attachments: vec![],
    };
    let error = core
        .send_current_turn("cloud".into(), CLOUD_ID.into(), turn.clone(), None)
        .unwrap_err();
    assert!(error.to_string().contains("runtime is busy"), "{error}");
    assert!(!root.join("commands").exists());

    fs::remove_file(root.join("cloud-running")).unwrap();
    let super::conversation_history::ConversationRead::Load(read) =
        core.prepare_submission_history("cloud", CLOUD_ID).unwrap()
    else {
        panic!("Cloud admission needs current activity");
    };
    core.finish_submission_history(read.load()).unwrap();
    let (sent, ticket, _) = core
        .dispatch_send(|core| core.send_current_turn("cloud".into(), CLOUD_ID.into(), turn, None));
    sent.unwrap();
    let ticket = ticket.expect("Cohub submission ticket");

    struct WakeThread(std::thread::Thread);
    impl std::task::Wake for WakeThread {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(WakeThread(std::thread::current())));
    core.session
        .active_state
        .live()
        .unwrap()
        .register_waker(&waker);
    let advance_until = |core: &mut CoreRuntime, ready: &dyn Fn(&CoreRuntime) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            core.drain_runtime().unwrap();
            if ready(core) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::park_timeout(
                deadline.saturating_duration_since(std::time::Instant::now()),
            );
        }
    };
    advance_until(core, &|core| core.execution_results.contains_key(&ticket));
    assert!(core.execution_results.remove(&ticket).unwrap().is_ok());
    let snapshot = core.snapshot_result().unwrap().snapshot.unwrap();
    assert_eq!(snapshot.run_state, RunState::Running);
    assert!(core.runs_elsewhere(CLOUD_ID));
    assert!(matches!(core.session.active_state, ActiveState::Cohub(_)));
    fs::write(root.join("cloud-finished"), "").unwrap();
    advance_until(core, &|core| !core.session.turn_running());
    assert!(!core.runs_elsewhere(CLOUD_ID));
    assert!(!core.observed_activity_facts().iter()
        .any(|activity| activity.conversation_id == CLOUD_ID && activity.blocks_idle_submission));
    assert!(
        core.snapshot_result()
            .unwrap()
            .snapshot
            .unwrap()
            .actions
            .can_send
    );
}

#[test]
fn cohub_history_and_bridge_release_host_runtime_for_catalog_and_lifecycle_commands() {
    use velune_application_api::{LOCAL_RUNTIME_ID, RuntimeLifecycleAction};

    for live in [false, true] {
        let root = TempRoot::new("cohub-host-runtime");
        let mut app = cloud_session_fixture(&root, true);
        let core = &mut app.runtime;
        open_test_cloud(core, live);
        assert!(core.session.turn_running());
        assert!(!core.runtime_in_use("cloud"));
        core.select_runtime("cloud".into()).unwrap();
        for action in [
            RuntimeLifecycleAction::Stop,
            RuntimeLifecycleAction::Restart,
        ] {
            let error = core
                .control_agent_runtime_lifecycle(LOCAL_RUNTIME_ID, action)
                .unwrap_err();
            assert_eq!(
                crate::Failure::from(error).class(),
                crate::FailureClass::Unsupported
            );
        }
        let mut runtime = core
            .resolve_runtime_address("cloud")
            .configured_instance()
            .unwrap()
            .clone();
        runtime
            .settings
            .insert("apiBaseUrl".into(), "https://other.example.invalid".into());
        assert!(core.upsert_runtime(runtime).unwrap().execution_invalidated);
        assert!(matches!(core.session.active_state, ActiveState::Empty));
        if live {
            assert_eq!(commands(&root), "init\nshutdown\n");
        }
        open_test_cloud(core, live);
        assert!(core.session.turn_running());
        assert!(
            core.delete_agent_harness("cloud")
                .unwrap()
                .execution_invalidated
        );
        assert!(matches!(core.session.active_state, ActiveState::Empty));
        if live {
            assert_eq!(commands(&root), "init\nshutdown\ninit\nshutdown\n");
        }
    }
}
