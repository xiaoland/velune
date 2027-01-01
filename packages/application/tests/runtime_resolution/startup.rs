use super::*;

#[test]
fn startup_checks_share_node_and_give_each_version_command_its_own_budget() {
    let _probe = probe_fixture();
    let root = TempRoot::new("resolution-startup-versions");
    let node = root.executable(
        "node",
        r#"#!/bin/sh
case "$1" in
    --version)
        printf 'node\n' >> "$0.calls"
        /bin/sleep 2
        printf 'v24.22.1\n'
        ;;
    --input-type=module)
        /bin/sleep 2
        printf '{"binary":"%s"}\n' "$3"
        ;;
    *) exec /bin/sh "$@" ;;
esac
"#,
    );
    let app = open(&root);
    let events = root.join("events");
    let harnesses = [
        ("first", RuntimeKind::ClaudeCode, "2.1.300"),
        ("second", RuntimeKind::Pi, "1.0.2"),
        ("third", RuntimeKind::ClaudeCode, "2.1.300"),
    ];
    for (id, kind, version) in harnesses {
        let delay = if id == "third" { "" } else { "/bin/sleep 2\n" };
        let binary = root.executable(
            format!("cli-{id}"),
            format!(
                "#!/bin/sh\n{delay}printf '%s\\n' {} >> {}\nprintf '{version}\\n'\n",
                json!(id),
                json!(events)
            ),
        );
        let mut runtime = instance(&root, id, kind, &binary, &node);
        runtime.enabled = false;
        save(&app, runtime);
    }
    app.close(false).unwrap();
    let mut config = stored(&root);
    for runtime in config["agentHarnesses"].as_array_mut().unwrap() {
        runtime["enabled"] = true.into();
    }
    write_stored(&root, &config);

    let app = open(&root);
    for (id, _, version) in harnesses {
        let health = settled_health(&app, id);
        assert!(
            matches!(&health, HarnessExecutableHealth::Available { resolved }
                if resolved.iter().any(|entry| entry.version.as_deref() == Some(version))),
            "healthy staged probe failed for {id}: {health:?}"
        );
    }
    app.close(false).unwrap();
    assert_eq!(root.read("node.calls"), "node\n");
    let events = root.read("events");
    assert_ne!(
        events.lines().next(),
        Some("third"),
        "startup should leave the third host check queued until a slot is free"
    );
}

#[test]
fn startup_health_does_not_delay_first_list_or_repeat() {
    let _probe = probe_fixture();
    let seed = TempRoot::new("resolution-startup-seed");
    let marker = seed.join("started");
    let release = seed.join("release");
    let slow = seed.executable(
        "slow",
        format!(
            "#!/bin/sh\nprintf 'probe\\n' >> {}\nwhile [ ! -f {} ]; do /bin/sleep 0.02; done\nprintf '2.1.300\\n'\n",
            json!(marker),
            json!(release)
        ),
    );
    let app = open(&seed);
    let mut runtime = instance(
        &seed,
        "claude",
        RuntimeKind::ClaudeCode,
        &slow,
        Path::new("/unused"),
    );
    runtime.settings.remove("nodeBinary");
    runtime.enabled = false;
    save(&app, runtime);
    app.close(false).unwrap();

    let mut config = stored(&seed);
    config["agentHarnesses"][0]["enabled"] = true.into();
    write_stored(&seed, &config);
    let app = open(&seed);
    for snapshot in [list(&app), list(&app)] {
        assert_eq!(snapshot.runtime_instances.len(), 1);
        assert!(snapshot.harness_executable_health.unwrap().is_empty());
    }
    assert!(wait_until(Duration::from_secs(8), || marker.exists()));
    fs::write(release, []).unwrap();
    let health = settled_health(&app, "claude");
    assert!(
        matches!(&health, HarnessExecutableHealth::Available { resolved }
            if resolved.iter().any(|entry| entry.version.as_deref() == Some("2.1.300"))),
        "unexpected startup health: {health:?}"
    );
    app.close(false).unwrap();
    assert_eq!(fs::read_to_string(marker).unwrap(), "probe\n");
}

#[test]
fn save_returns_before_background_timeout_and_preserves_intent() {
    let _probe = probe_fixture();
    let fixture = TempRoot::new("resolution-save-timeout");
    let binary = fixture.executable("blocked", "#!/bin/sh\nexec /bin/sleep 90\n");
    let app = open(&fixture);
    let mut runtime = instance(
        &fixture,
        "claude",
        RuntimeKind::ClaudeCode,
        &binary,
        Path::new("/unused"),
    );
    runtime.settings.remove("nodeBinary");
    let Response::UpsertRuntime(update) = execute(&app, Command::UpsertRuntime { runtime }) else {
        panic!("missing save receipt");
    };
    assert!(update.harness_executable_health.unwrap().is_empty());
    assert_eq!(
        stored(&fixture)["agentHarnesses"][0]["settings"]["binary"],
        json!(binary)
    );
    let observation = serde_json::to_value(settled_health(&app, "claude")).unwrap();
    assert_eq!(observation["reason"]["kind"], "probe_timeout");
    let message = observation["message"].as_str().unwrap();
    for part in ["binary_version", "排队 ", "执行 ", "预算 3000 ms"] {
        assert!(message.contains(part), "missing {part} in {message}");
    }
    app.close(false).unwrap();
}
