use super::*;

#[tokio::test]
async fn cage_lifecycle_intent_waits_for_start_without_requiring_a_probe() {
    use crate::config::{AgentRuntime, RuntimeEnvironmentSpec};
    use velune_application_api::RuntimeLifecycleAction;

    let root = velune_test_support::TempRoot::new("cage-lifecycle-intent");
    let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = gate.local_addr().unwrap().port();
    let program = r#"case "$1" in
    start)
        exec /usr/bin/python3 -c 'import socket, sys
with socket.create_connection(("127.0.0.1", int(sys.argv[1]))) as gate:
    gate.recv(1)
sys.exit(1)' "$port"
        ;;
    agent)
        printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false}]}}'
        ;;
    *) exit 2 ;;
esac
"#;
    let cage = root.executable("cage", format!("#!/bin/sh\nport={port}\n{program}"));
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("cage-lifecycle".into());
    let lifecycle = |action| Command::ControlAgentRuntime {
        runtime_id: "cage".into(),
        action,
    };
    app.execute(
        view.clone(),
        Command::UpsertAgentRuntime {
            runtime: AgentRuntime {
                id: "cage".into(),
                name: "Synthetic Cage".into(),
                spec: RuntimeEnvironmentSpec::ClaudeCageLocal {
                    cage_binary: cage.to_string_lossy().into_owned(),
                    managed_home_root: None,
                    remote_resources_directory: None,
                },
                environment_settings: Default::default(),
                built_in: false,
                enabled: true,
            },
        },
    )
    .unwrap();
    app.execute(view.clone(), lifecycle(RuntimeLifecycleAction::Start))
        .unwrap();
    let (started, _) = tokio::time::timeout(Duration::from_secs(30), gate.accept())
        .await
        .expect("synthetic Cage did not start")
        .unwrap();
    let stop = enqueue(&app, &view, lifecycle(RuntimeLifecycleAction::Stop));
    app.execute(view.clone(), Command::ReadComposerOwner)
        .unwrap();
    let pending = stop.try_recv();
    drop(started);
    assert!(matches!(pending, Err(mpsc::TryRecvError::Empty)));
    let failure = stop
        .recv_timeout(Duration::from_secs(30))
        .expect("Cage Stop did not resume after the Start result")
        .err()
        .expect("this Cage rejects an unsupported lifecycle operation");
    assert!(failure.message.contains("生命周期能力"), "{failure}");
    let Response::ProbeAgentRuntime(probe) = app
        .execute(
            view,
            Command::ProbeAgentRuntime {
                runtime_id: "cage".into(),
            },
        )
        .unwrap()
    else {
        panic!("Cage probe response");
    };
    assert!(matches!(probe.health.cage_agent,
        velune_application_api::RuntimeHealthCheck::Unavailable { reason }
        if reason.contains("Cage 无法完成启动")
    ));
    app.close(false).unwrap();
}

pub(super) fn enqueue(
    app: &ApplicationService,
    view: &ClientViewId,
    command: Command,
) -> mpsc::Receiver<Result<ApplicationReply, Failure>> {
    let (reply, result) = mpsc::channel();
    app.sender
        .send(Job::Execute(CommandRequest {
            view: ClientView::Primary(view.clone()),
            context: None,
            command: Box::new(command),
            cancellation: None,
            queued_at: Instant::now(),
            history_completion: app.sender.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
            reply: reply.into(),
        }))
        .unwrap();
    result
}

#[test]
fn workspace_intent_waits_for_background_capacity() {
    let root = velune_test_support::TempRoot::new("workspace-intent-capacity");
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("workspace".into());
    let cwd = root.dir("command");
    let readers = (0..9)
        .map(|_| {
            enqueue(
                &app,
                &view,
                Command::RunRuntimeCommand {
                    request: velune_application_api::WorkspaceCommandRequest {
                        workspace_id: None,
                        runtime_id: "local".into(),
                        runtime_path: Some(cwd.to_string_lossy().into_owned()),
                        argv: vec![
                            "/bin/sh".into(),
                            "-c".into(),
                            "while [ ! -f release ]; do sleep 0.01; done; printf finished".into(),
                        ],
                        environment: Default::default(),
                        timeout_ms: Some(10_000),
                        stdin: None,
                    },
                },
            )
        })
        .collect::<Vec<_>>();
    app.execute(view, Command::ReadComposerOwner).unwrap();
    std::fs::write(cwd.join("release"), []).unwrap();
    for reader in readers {
        assert!(matches!(
            reader.recv_timeout(Duration::from_secs(10)).unwrap().unwrap().response,
            Response::RuntimeCommand(output) if output.stdout == "finished"
        ));
    }
    app.close(false).unwrap();
}
