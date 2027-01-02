use super::*;

#[test]
fn hung_git_does_not_block_the_owner_and_same_directory_reads_share_a_deadline() {
    const WIRE: &str = "VELUNE_GIT_TIMEOUT_TEST_WIRE";
    if std::env::var_os(WIRE).is_none() {
        let temp = TempRoot::new("git-timeout");
        let git = temp.join("git");
        fs::write(
            &git,
            "#!/bin/sh\nif [ \"$1\" = '--fixture-warmup' ]; then exit 0; fi\n[ \"$GIT_TERMINAL_PROMPT\" = 0 ] || exit 2\nprintf 'started\\n' >> \"$VELUNE_GIT_TIMEOUT_TEST_WIRE\"\nexec sleep 60\n",
        )
        .unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
        // Keep cold execution of the newly written shim outside the git deadline.
        assert!(
            velune_process::command(&git)
                .arg("--fixture-warmup")
                .status()
                .unwrap()
                .success()
        );
        assert!(!temp.join("wire").exists());
        let path =
            std::env::join_paths(std::iter::once(git.parent().unwrap().to_owned()).chain(
                std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>(),
            ))
            .unwrap();
        let status = velune_process::command(std::env::current_exe().unwrap())
            .arg("hung_git_does_not_block_the_owner_and_same_directory_reads_share_a_deadline")
            .arg("--nocapture")
            .env("PATH", path)
            .env(WIRE, temp.join("wire"))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let wire = std::path::PathBuf::from(std::env::var_os(WIRE).unwrap());
    let fixture = Fixture::codex();
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let app = open_control_service(&fixture);
    let runtime_id = "git-timeout-codex";
    let id = created_codex(&app, &fixture, runtime_id, native_selection());
    let branch = || Command::ReadWorkingBranch {
        runtime_id: runtime_id.into(),
        conversation_id: id.clone(),
    };
    let start = Instant::now();
    let first = request_later(&app, "control-view", branch());
    while !wire.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "git probe never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let probe_started = Instant::now();
    let impact = app.shutdown_impact().unwrap();
    assert_eq!(impact.stopping_work_count, 0);
    assert!(
        impact.blocking_failure.is_none(),
        "Git 只读查询不应阻止退出"
    );
    let second = request_later(&app, "other-view", branch());
    let owner_reply = request_later(
        &app,
        "independent-view",
        Command::ReadConversationActivity { since: 0 },
    );
    assert!(matches!(
        owner_reply
            .recv_timeout(Duration::from_millis(700))
            .unwrap()
            .unwrap(),
        Response::ReadConversationActivity(_),
    ));
    for reply in [first, second] {
        assert!(matches!(
            reply.recv_timeout(Duration::from_secs(4)).unwrap().unwrap(),
            Response::ReadWorkingBranch(None),
        ));
    }
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert!(probe_started.elapsed() < Duration::from_secs(4));
    let cached_at = Instant::now();
    let cached = request_later(&app, "third-view", branch());
    assert!(matches!(
        cached
            .recv_timeout(Duration::from_millis(700))
            .unwrap()
            .unwrap(),
        Response::ReadWorkingBranch(None),
    ));
    assert_eq!(fs::read_to_string(wire).unwrap(), "started\n");
    eprintln!(
        "git timeout {:?}, cached unknown {:?}",
        start.elapsed(),
        cached_at.elapsed()
    );

    let (reply, working_changes) = mpsc::channel();
    app.sender
        .send(Job::Execute(CommandRequest {
            view: ClientView::Primary(ClientViewId("control-view".into())),
            context: None,
            history_completion: app.sender.clone(),
            command: Box::new(Command::ReadWorkingChanges {
                runtime_id: runtime_id.into(),
                conversation_id: id,
            }),
            cancellation: None,
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::none(),
            reply: reply.into(),
        }))
        .unwrap();
    app.close(false).unwrap();
    assert!(matches!(working_changes.recv(), Err(mpsc::RecvError)));
}

#[test]
fn quit_cancels_an_in_flight_environment_probe() {
    let root = TempRoot::new("quit-environment-probe");
    root.executable(
        "cage",
        r#"#!/bin/sh
here=${0%/*}
[ "$*" = 'agent capabilities' ] || exit 2
touch "$here/probe-entered"
while [ ! -f "$here/probe-release" ]; do sleep 0.05; done
exit 1
"#,
    );
    let app = ApplicationService::open(Options {
        home_directory: root.join("app"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let runtime_id = "quit-cage";
    app.execute(
        ClientViewId("setup".into()),
        Command::UpsertAgentRuntime {
            runtime: crate::config::AgentRuntime {
                id: runtime_id.into(),
                name: "Synthetic Cage".into(),
                spec: crate::config::RuntimeEnvironmentSpec::ClaudeCageLocal {
                    cage_binary: root.join("cage").to_string_lossy().into_owned(),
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
    let reply = request_later(
        &app,
        "probe",
        Command::ProbeAgentRuntime {
            runtime_id: runtime_id.into(),
        },
    );
    let watchdog = Duration::from_secs(30);
    assert!(velune_test_support::wait_until(watchdog, || root.exists("probe-entered")));
    let impact = app.shutdown_impact().unwrap();
    let closed = app.close(false);
    fs::write(root.join("probe-release"), []).unwrap();
    assert_eq!(
        impact.blocking_failure, None,
        "{impact:?}, close: {closed:?}"
    );
    closed.unwrap();
    assert!(matches!(
        reply.recv_timeout(watchdog),
        Ok(Err(failure)) if failure.class() == FailureClass::Closed
    ));
}

#[test]
fn hung_remote_helpers_leave_owner_available() {
    const ROOT: &str = "VELUNE_HUNG_REMOTE_TEST_ROOT";
    if std::env::var_os(ROOT).is_none() {
        let root = TempRoot::new("hung-remote-helpers");
        root.executable("cage", velune_test_support::HUNG_CAGE_PROBE);
        root.executable("ssh", velune_test_support::HUNG_SSH_PREPARATION);
        let path = std::env::join_paths(
            std::iter::once(root.path().to_owned())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let status = velune_process::command(std::env::current_exe().unwrap())
            .arg("hung_remote_helpers_leave_owner_available")
            .arg("--nocapture")
            .env("PATH", path)
            .env(ROOT, root.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os(ROOT).unwrap());
    let program = |name: &str| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join(name))
            .find(|path| path.is_file())
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    let app = ApplicationService::open(Options {
        home_directory: root.join("app"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    let setup = |command| app.execute(ClientViewId("setup".into()), command).unwrap();
    setup(Command::UpsertAgentRuntime {
        runtime: crate::config::AgentRuntime {
            id: "test-cage".into(),
            name: "Synthetic Cage".into(),
            spec: crate::config::RuntimeEnvironmentSpec::ClaudeCageLocal {
                cage_binary: program("cage"),
                managed_home_root: None,
                remote_resources_directory: None,
            },
            environment_settings: Default::default(),
            built_in: false,
            enabled: true,
        },
    });
    setup(Command::UpsertRuntimeWithExecution {
        runtime: crate::config::RuntimeInstance {
            enabled: true,
            id: "test-acp".into(),
            name: "Synthetic ACP".into(),
            type_id: crate::conversation::RuntimeKind::Acp,
            gateway_id: "default".into(),
            settings: BTreeMap::from([("binary".into(), "/unused-acp".into())]),
        },
        execution: crate::RuntimeExecution {
            transport: crate::RuntimeTransport::Ssh {
                binary: program("ssh"),
                destination: "synthetic".into(),
                port: None,
            },
            remote_resources_directory: Some("/synthetic-resources".into()),
            ..Default::default()
        },
    });
    let create = |cwd: Option<&str>| Command::CreateConversation {
        runtime_id: "test-acp".into(),
        cwd: cwd.map(str::to_owned),
        temporary: false,
        project: None,
        selection: None,
    };
    let probe = || Command::ProbeAgentRuntime {
        runtime_id: "test-cage".into(),
    };
    let first = request_later(&app, "cage-1", probe());
    let default_cwd = request_later(&app, "from-home", create(None));
    let explicit_cwd = request_later(&app, "from-cwd", create(Some("/synthetic-project")));
    let watchdog = Duration::from_secs(30);
    for name in ["cage-wire", "home-wire", "cwd-wire"] {
        assert!(
            velune_test_support::wait_until(watchdog, || root.join(name).exists()),
            "{name} did not start"
        );
    }
    let (reply, second) = mpsc::channel();
    app.sender
        .send(Job::Execute(CommandRequest {
            view: ClientView::Primary(ClientViewId("cage-2".into())),
            context: None,
            history_completion: app.sender.clone(),
            command: Box::new(probe()),
            cancellation: None,
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
            reply: reply.into(),
        }))
        .unwrap();
    let independent =
        request_later(&app, "independent", Command::ReadComposerOwner).recv_timeout(watchdog);
    fs::write(root.join("release"), []).unwrap();
    assert!(matches!(
        independent.unwrap().unwrap(),
        Response::ReadComposerOwner(_)
    ));
    for reply in [default_cwd, explicit_cwd] {
        let Err(failure) = reply.recv_timeout(watchdog).unwrap() else {
            panic!("directory failure expected");
        };
        assert_eq!(failure.class(), FailureClass::Unavailable);
    }
    let first = first.recv_timeout(watchdog).unwrap().unwrap();
    let second = second.recv_timeout(watchdog).unwrap().unwrap().response;
    for response in [first, second] {
        let Response::ProbeAgentRuntime(report) = response else {
            panic!("missing runtime probe report");
        };
        assert_ne!(
            report.health.cage_agent,
            velune_application_api::RuntimeHealthCheck::Available
        );
    }
    for name in ["cage-wire", "home-wire", "cwd-wire"] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "started\n");
    }
    app.close(false).unwrap();
}
