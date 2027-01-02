use super::*;

#[test]
fn d06_search_uses_the_current_ssh_path_on_first_send() {
    check_d06_first_send(D06Intent::SearchBinary, true, false, false);
}

#[test]
fn d06_pinned_first_send_keeps_the_locked_ssh_path() {
    check_d06_first_send(D06Intent::Fixed, true, false, false);
}

#[test]
fn d06_search_first_send_with_unchanged_ssh_path() {
    check_d06_first_send(D06Intent::SearchBinary, false, false, false);
}

#[test]
fn d06_existing_ssh_process_does_not_look_up_search_again() {
    check_d06_first_send(D06Intent::SearchBinary, false, true, false);
}

#[test]
fn d06_ssh_launch_checks_the_current_node_search_candidate() {
    check_d06_first_send(D06Intent::SearchNode, true, false, true);
}

#[test]
fn d06_switched_binary_is_confirmed_only_on_the_first_new_process() {
    check_d06_first_send(D06Intent::SearchBinary, true, false, true);
}

fn install_ssh_candidates(root: &TempRoot, intent: D06Intent) -> std::path::PathBuf {
    root.write(
        "sitecustomize.py",
        r#"import pathlib, sys

def observe_request(frame, event, request):
    if (event == 'return' and frame.f_code.co_filename == 'remote_bootstrap.py'
            and frame.f_code.co_name == 'receive' and isinstance(request, dict)):
        with pathlib.Path(__file__).with_name('ssh-operations').open('a') as log:
            log.write(request['operation'] + '\n')
        sys.setprofile(None)

if sys.argv[0] == '-c':
    sys.setprofile(observe_request)
"#,
    );
    root.executable(
        "codex-fixture",
        include_str!("../../../test-support/fixtures/codex/send_turn.py"),
    );
    for candidate in ["A", "B"] {
        root.executable(
            format!("{candidate}/codex"),
            r#"#!/bin/sh
bin_dir=${0%/*}
fixture=${bin_dir%/*}
if [ "$1" = "--version" ]; then
    printf . >> "$bin_dir/version-calls"
    printf 'codex-cli 0.166.0\n'
    exit 0
fi
VELUNE_TEST_CODEX_MARKER="$bin_dir/turn-received" exec "$fixture/codex-fixture" "$@"
"#,
        );
    }
    if intent == D06Intent::SearchNode {
        for candidate in ["A", "B"] {
            root.executable(
                format!("{candidate}/node"),
                "#!/bin/sh\nprintf . >> \"${0%/*}/node-version\"\nprintf 'v24.0.0\\n'\n",
            );
        }
    }
    let ssh = root.executable(
        "ssh",
        r#"#!/bin/sh
fixture=${0%/*}
for command do :; done
printf . >> "$fixture/connections"
if [ -f "$fixture/delay" ]; then /bin/sleep "$(/bin/cat "$fixture/delay")"; fi
HOME="$fixture/home" PYTHONPATH="$fixture${PYTHONPATH:+:$PYTHONPATH}" PATH="$(/bin/cat "$fixture/search-path"):$PATH" exec /bin/sh -c "$command"
"#,
    );
    if let Some(delay) = std::env::var_os("VELUNE_P0_SSH_DELAY_MS") {
        let millis: u32 = delay.to_str().unwrap().parse().unwrap();
        assert!(millis <= 200);
        root.write("delay", format!("{:.3}", f64::from(millis) / 1000.0));
    }
    ssh
}
fn check_d06_first_send(
    intent: D06Intent,
    path_changed: bool,
    reuse_process: bool,
    second_launch: bool,
) {
    const ID: &str = "d06-codex";
    let _probe = probe_fixture();
    let root = TempRoot::new("resolution-d06");
    let guest_home = root.dir("home");
    let ssh = install_ssh_candidates(&root, intent);
    let connections = || fs::metadata(root.join("connections")).map_or(0, |log| log.len());
    let set_path = |first: &str, second: &str| {
        root.write(
            "search-path",
            std::env::join_paths([root.join(first), root.join(second)])
                .unwrap()
                .as_encoded_bytes(),
        );
    };
    set_path("A", "B");
    let candidate_a = root.join("A/codex");
    let node = root.executable("node", "#!/bin/sh\nprintf 'v24.0.0\\n'\n");
    let app = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    let d06_runtime = RuntimeInstance {
        id: ID.into(),
        name: "D06 synthetic Codex".into(),
        enabled: true,
        type_id: RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: [
            (
                "binary".into(),
                if intent == D06Intent::SearchBinary {
                    "search".into()
                } else {
                    candidate_a.to_str().unwrap().into()
                },
            ),
            (
                "nodeBinary".into(),
                if intent == D06Intent::SearchNode {
                    "search"
                } else {
                    node.to_str().unwrap()
                }
                .into(),
            ),
            (
                "agentDir".into(),
                guest_home.join(".codex").to_str().unwrap().into(),
            ),
        ]
        .into(),
    };
    let Response::UpsertRuntimeWithExecution(_) = execute(
        &app,
        Command::UpsertRuntimeWithExecution {
            runtime: d06_runtime,
            execution: RuntimeExecution {
                transport: RuntimeTransport::Ssh {
                    binary: ssh.to_str().unwrap().into(),
                    destination: "synthetic-guest".into(),
                    port: None,
                },
                remote_resources_directory: if std::env::var_os(
                    "VELUNE_INTENT_D06_DEFAULT_RESOURCES",
                )
                .is_some()
                {
                    None
                } else {
                    Some(root.dir("guest-resources").to_str().unwrap().into())
                },
                home: RuntimeHome::Existing {
                    path: guest_home.to_str().unwrap().into(),
                },
            },
        },
    ) else {
        panic!("D06: expected a runtime save receipt");
    };
    if intent != D06Intent::Fixed {
        let first_candidate = if intent == D06Intent::SearchNode {
            root.join("A/node")
        } else {
            candidate_a
        };
        let observed = settled_health(&app, ID);
        assert!(
            matches!(&observed, HarnessExecutableHealth::Available { resolved }
                if resolved.iter().any(|entry| Path::new(&entry.path) == first_candidate)),
            "D06: first SSH probe must observe candidate A: {observed:?}"
        );
    }
    assert!(!root.exists("A/turn-received") && !root.exists("B/turn-received"));

    if path_changed {
        set_path("B", "A");
    }
    let version_calls = |candidate: &str, name: &str| {
        fs::metadata(root.join(format!("{candidate}/{name}"))).map_or(0, |log| log.len())
    };
    let launch = |label: &str| {
        let before_send = connections();
        let started = Instant::now();
        let Response::CreateConversationWithTurn(outcome) = execute(
            &app,
            Command::CreateConversationWithTurn {
                runtime_id: ID.into(),
                cwd: Some(guest_home.to_str().unwrap().into()),
                temporary: false,
                project: None,
                selection: None,
                first_turn: FirstTurn {
                    submission_id: None,
                    target_runtime_id: ID.into(),
                    turn: ComposedTurn {
                        ignore_daily_limit: false,
                        text: "read-only fixture message".into(),
                        effort: None,
                        permission_mode: None,
                        attachments: Vec::new(),
                    },
                    composer: None,
                },
            },
        ) else {
            panic!("D06: expected a first-turn receipt");
        };
        eprintln!(
            "D06 {label} send ({} {}) {:.3} ms",
            match intent {
                D06Intent::SearchBinary => "search",
                D06Intent::SearchNode => "node-search",
                D06Intent::Fixed => "pinned",
            },
            if path_changed { "changed" } else { "unchanged" },
            started.elapsed().as_secs_f64() * 1_000.0,
        );
        eprintln!(
            "D06 {label} send connections: {}",
            connections() - before_send
        );
        assert!(matches!(outcome.turn, FirstTurnOutcome::Sent { .. }));
        outcome.created.snapshot.unwrap().conversation.id
    };
    let wait_for_idle = |id: &str| {
        assert!(wait_until(Duration::from_secs(5), || matches!(
            execute(&app, Command::ReadSnapshot { runtime_id: ID.into(), conversation_id: id.into() }),
            Response::ReadSnapshot(result) if result.snapshot.as_ref().is_some_and(|snapshot| snapshot.actions.can_send)
        )));
    };
    let first_id = launch("first");
    if second_launch {
        let probe = if intent == D06Intent::SearchNode {
            "node-version"
        } else {
            "version-calls"
        };
        let first_calls = version_calls("B", probe);
        wait_for_idle(&first_id);
        let second_id = launch("second");
        assert_ne!(first_id, second_id);
        assert_eq!(
            first_calls, 1,
            "D06: changed executable must be confirmed once"
        );
        assert_eq!(
            version_calls("B", probe),
            first_calls,
            "D06: unchanged candidate was confirmed again"
        );
        let field = if intent == D06Intent::SearchNode {
            "node"
        } else {
            "codex"
        };
        let expected = root.join(format!("B/{field}"));
        let snapshot = list(&app);
        assert!(
            matches!(
                snapshot.harness_executable_health.as_ref().and_then(|health| health.get(ID)),
                Some(HarnessExecutableHealth::Available { resolved })
                    if resolved.iter().any(|entry| Path::new(&entry.path) == expected)
            ),
            "D06: fresh health observation must publish the changed executable"
        );
    }
    let turns_received = (
        root.exists("A/turn-received"),
        root.exists("B/turn-received"),
    );
    if reuse_process {
        let id = first_id;
        set_path("B", "A");
        let message = |text: &str| ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: None,
            permission_mode: None,
            attachments: Vec::new(),
        };
        wait_for_idle(&id);
        let session_requests = || {
            // Creating a native session can start a background project check.
            // The fake transport observes it alongside session operations.
            let operations = fs::read_to_string(root.join("ssh-operations")).unwrap();
            assert!(
                operations
                    .lines()
                    .any(|operation| matches!(operation, "launch" | "launch_detached"))
            );
            operations
                .lines()
                .filter(|operation| *operation != "repository_checkout")
                .count()
        };
        let before_follow_up = session_requests();
        let started = Instant::now();
        assert!(matches!(
            execute(
                &app,
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: ID.into(),
                    target_runtime_id: ID.into(),
                    conversation_id: id.clone(),
                    selection: None,
                    turn: message("hold conversation open"),
                }
            ),
            Response::SendTurn(_)
        ));
        eprintln!(
            "D06 follow-up {:.3} ms",
            started.elapsed().as_secs_f64() * 1_000.0
        );
        let before_steer = session_requests();
        let started = Instant::now();
        assert!(matches!(
            execute(
                &app,
                Command::SteerTurn {
                    submission_id: None,
                    runtime_id: ID.into(),
                    conversation_id: id.clone(),
                    target_runtime_id: Some(ID.into()),
                    turn: message("fixture steering"),
                }
            ),
            Response::SteerTurn(_)
        ));
        eprintln!(
            "D06 steer {:.3} ms",
            started.elapsed().as_secs_f64() * 1_000.0
        );
        assert!(root.exists("A/steer-received") && !root.exists("B/steer-received"));
        assert!(!root.exists("B/turn-received"));
        assert_eq!(
            (
                before_steer - before_follow_up,
                session_requests() - before_steer
            ),
            (0, 0),
            "follow-up and steer must reuse the existing session without another SSH request"
        );
    }
    // A newly accepted turn may still be finishing; close the isolated fixture before asserting.
    assert!(wait_until(Duration::from_secs(5), || {
        match app.close(true) {
            Ok(()) => true,
            Err(failure) if failure.code == "busy" => false,
            Err(failure) => panic!("D06: fixture shutdown failed ({})", failure.code),
        }
    }));
    let use_b = intent == D06Intent::SearchBinary && path_changed;
    assert_eq!(
        turns_received,
        (!use_b, use_b),
        "D06: which SSH candidate actually received turn/start (A, B)",
    );
}
