use super::*;

fn fake_ssh(root: &TempRoot) -> RuntimeExecution {
    let home = root.dir("guest");
    let ssh = root.executable(
        "ssh",
        r#"#!/usr/bin/env python3
import json, os, pathlib, re, shlex, subprocess, sys, time
root = pathlib.Path(__file__).parent
if (root / "fail-ssh").exists():
    sys.exit(255)
command = shlex.split(sys.argv[-1])
size = int(re.search(r"remaining = (\d+)", command[-1])[1])
payload = sys.stdin.buffer.read()
length, body = payload[size:].split(b"\n", 1)
request = json.loads(body[:int(length)])
argv = request.get("argv", [])
if request["operation"] == "prepare_executables" or any(
    "executable_metadata.py" in arg or arg.endswith(("/node", "/claude")) for arg in argv
):
    hold = root / "hold-health"
    held = hold.exists()
    with (root / "probes").open("a") as log:
        print(request["operation"], file=log)
    if held:
        # Exceed the former shared deadline before the guest starts its stage budgets.
        time.sleep(3.2)
        while hold.exists():
            time.sleep(0.02)
sys.exit(subprocess.run(command, input=payload, env={**os.environ, "HOME": str(root / "guest")}).returncode)
"#,
    );
    RuntimeExecution {
        transport: RuntimeTransport::Ssh {
            binary: ssh.to_string_lossy().into_owned(),
            destination: "synthetic-guest".into(),
            port: None,
        },
        remote_resources_directory: Some(
            root.dir("guest-resources").to_string_lossy().into_owned(),
        ),
        home: RuntimeHome::Existing {
            path: home.to_string_lossy().into_owned(),
        },
    }
}

#[test]
fn ssh_health_deduplicates_startup_refresh_and_save() {
    let _probe = probe_fixture();
    let root = TempRoot::new("resolution-ssh-health");
    let execution = fake_ssh(&root);
    let resources = root.dir("resources");
    let packaged = Path::new(env!("CARGO_MANIFEST_DIR")).join("../agent-runtime/resources");
    for name in include_str!("../../../agent-runtime/resource-scripts.txt").lines() {
        fs::copy(packaged.join(name), resources.join(name)).unwrap();
    }
    let node = root.executable("node", "#!/bin/sh\nprintf 'v24.0.0\\n'\n");
    let binary = root.executable("claude", "#!/bin/sh\nprintf '2.1.300\\n'\n");
    let session = "4b35517b-4773-4496-8c74-9a3370bb7796";
    root.write(
        format!("cage/projects/synthetic/{session}.jsonl"),
        json!({
            "type": "user", "entrypoint": "cli", "uuid": session, "sessionId": session, "cwd": root.path(),
            "timestamp": "2026-12-18T12:00:00.000Z",
            "message": {"role": "user", "content": "synthetic first-screen history"}
        })
        .to_string()
            + "\n",
    );
    // A programmatic `-p` run carries no origin evidence and must stay out of the default view.
    let unattributed = "9c1f2d3e-0000-4000-8000-000000000001";
    root.write(
        format!("cage/projects/synthetic/{unattributed}.jsonl"),
        json!({
            "type": "user", "entrypoint": "sdk-cli", "uuid": unattributed, "sessionId": unattributed,
            "cwd": root.path(), "timestamp": "2026-12-18T12:00:01.000Z",
            "message": {"role": "user", "content": "synthetic programmatic history"}
        })
        .to_string()
            + "\n",
    );
    let mut runtime = instance(&root, "cage", RuntimeKind::ClaudeCode, &binary, &node);
    let app = open(&root);
    runtime.enabled = false;
    execute(
        &app,
        Command::UpsertRuntimeWithExecution {
            runtime: runtime.clone(),
            execution: execution.clone(),
        },
    );
    app.close(false).unwrap();
    runtime.enabled = true;
    let mut config = stored(&root);
    config["agentHarnesses"][0]["enabled"] = true.into();
    write_stored(&root, &config);

    root.touch("hold-health");
    let app = open(&root);
    // This test asserts the default view: restore the origin scope the shared opener widens.
    execute(
        &app,
        Command::SetConversationBrowserPreferences {
            preferences: Default::default(),
        },
    );
    assert!(wait_until(Duration::from_secs(8), || root.exists("probes")));
    std::thread::scope(|scope| {
        let first = scope.spawn(|| list(&app));
        let second = scope.spawn(|| list(&app));
        let save = scope.spawn(|| {
            execute(
                &app,
                Command::UpsertRuntimeWithExecution { runtime, execution },
            )
        });
        for snapshot in [first.join().unwrap(), second.join().unwrap()] {
            assert_eq!(snapshot.runtime_instances.len(), 1);
            assert!(
                snapshot
                    .conversations
                    .iter()
                    .any(|row| row.native_id == session),
                "first-screen history unavailable, failures: {:?}",
                snapshot.history_failures,
            );
            assert!(
                !snapshot
                    .conversations
                    .iter()
                    .any(|row| row.native_id == unattributed),
                "a cold row without origin evidence must not enter the default view"
            );
            assert!(
                snapshot
                    .harness_executable_health
                    .unwrap_or_default()
                    .is_empty()
            );
        }
        let Response::UpsertRuntimeWithExecution(update) = save.join().unwrap() else {
            panic!("expected save receipt");
        };
        assert!(update.harness_executable_health.unwrap().is_empty());
    });
    fs::remove_file(root.join("hold-health")).unwrap();
    let observed = settled_health(&app, "cage");
    assert!(
        matches!(observed, HarnessExecutableHealth::Available { .. }),
        "{observed:?}"
    );
    app.close(false).unwrap();
    assert_eq!(root.read("probes"), "prepare_executables\n");
}

#[test]
fn ssh_health_distinguishes_transport_hung_cli_and_unsupported_version() {
    let _probe = probe_fixture();
    for (mode, expected, phase) in [
        ("hung", "probe_timeout", Some("binary_version")),
        ("transport", "version_probe_failed", Some("ssh_transport")),
        ("unsupported", "version_out_of_range", None),
    ] {
        let root = TempRoot::new("resolution-ssh-failure");
        let execution = fake_ssh(&root);
        if mode == "transport" {
            root.write("fail-ssh", "");
        }
        let source = if mode == "hung" {
            r#"#!/bin/sh
printf '%s' "$$" > "${0%/*}/cli-pid"
exec /bin/sleep 90
"#
        } else {
            "#!/bin/sh\nprintf '0.0.1\\n'\n"
        };
        let binary = root.executable("claude", source);
        let mut runtime = instance(
            &root,
            "cage",
            RuntimeKind::ClaudeCode,
            &binary,
            Path::new("/unused"),
        );
        runtime.settings.remove("nodeBinary");
        let app = open(&root);
        execute(
            &app,
            Command::UpsertRuntimeWithExecution { runtime, execution },
        );
        let health = settled_health(&app, "cage");
        let failure = health.diagnostic().unwrap();
        assert_eq!(failure.code, expected, "{failure:?}");
        if let Some(phase) = phase {
            assert!(
                failure.message.contains(phase) && failure.message.contains("预算"),
                "{failure:?}"
            );
            assert!(
                !failure.message.contains(binary.to_str().unwrap()),
                "{failure:?}"
            );
        }
        if mode == "hung" {
            assert!(failure.message.contains("预算 4000 ms"), "{failure:?}");
            let pid = root.read("cli-pid");
            assert!(
                !velune_process::command("/bin/kill")
                    .args(["-0", &pid])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success(),
                "hung version process survived its deadline"
            );
        }
        eprintln!("{mode}: {} {}", failure.code, failure.message);
        app.close(false).unwrap();
    }
}

#[test]
fn ssh_health_discards_late_result_after_configuration_returns_to_the_same_paths() {
    let _probe = probe_fixture();
    let root = TempRoot::new("resolution-ssh-generation");
    let execution = fake_ssh(&root);
    let binary = root.executable(
        "claude",
        r#"#!/bin/sh
root=${0%/*}
if /bin/mkdir "$root/old-started" 2>/dev/null; then
    while [ ! -f "$root/release-old" ]; do /bin/sleep 0.02; done
    printf '0.0.1\n'
    : > "$root/old-replied"
else
    printf '2.1.300\n'
fi
"#,
    );
    let replacement = root.executable("replacement", "#!/bin/sh\nprintf '2.1.301\\n'\n");
    let mut runtime = instance(
        &root,
        "cage",
        RuntimeKind::ClaudeCode,
        &binary,
        Path::new("/unused"),
    );
    runtime.settings.remove("nodeBinary");
    let app = open(&root);
    let configure = |path: &Path| {
        let mut next = runtime.clone();
        next.settings
            .insert("binary".into(), path.to_string_lossy().into_owned());
        execute(
            &app,
            Command::UpsertRuntimeWithExecution {
                runtime: next,
                execution: execution.clone(),
            },
        );
    };
    configure(&binary);
    assert!(
        wait_until(Duration::from_secs(8), || root.exists("old-started")),
        "first SSH probe did not start, requests: {:?}",
        fs::read_to_string(root.join("probes")),
    );
    configure(&replacement);
    assert!(
        matches!(settled_health(&app, "cage"), HarnessExecutableHealth::Available { resolved }
        if resolved[0].version.as_deref() == Some("2.1.301"))
    );
    configure(&binary);
    let current = settled_health(&app, "cage");
    assert!(
        matches!(&current, HarnessExecutableHealth::Available { resolved }
        if resolved[0].version.as_deref() == Some("2.1.300"))
    );
    root.touch("release-old");
    assert!(wait_until(Duration::from_secs(2), || root.exists("old-replied")));
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(settled_health(&app, "cage"), current);
    assert_eq!(root.read("probes").lines().count(), 3);
    app.close(false).unwrap();
}
