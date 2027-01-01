use super::*;
#[cfg(unix)]
use std::{
    thread,
    time::{Duration, Instant},
};
#[cfg(unix)]
#[path = "bootstrap_tests.rs"]
mod bootstrap_tests;
#[cfg(unix)]
#[path = "health_tests.rs"]
mod health_tests;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[test]
fn missing_transcript_file_is_recoverable_at_the_original_path() {
    let root = velune_test_support::TempRoot::new("transcript-retry");
    let path = root.join("missing.txt");
    let read = || ExecutionTarget::Local.read_file_slice(&path, 1024, 0, 1024, &helper_budget());

    let error = read().unwrap_err();
    assert_eq!(error.code(), "not_found");
    assert_eq!(error.to_string(), "此文件已不可用");
    root.write("missing.txt", "restored");
    assert_eq!(read().unwrap(), (b"restored".to_vec(), 8));
}

#[cfg(unix)]
#[test]
fn remote_helper_preserves_a_natural_exit_after_input_closes() {
    let request = json!({
        "operation": "launch",
        "argv": ["/bin/sh", "-c", "cat >/dev/null; printf 'report'"],
        "environment": {},
        "cwd": null,
        "interactive": false,
    });
    let command = ExecutionTarget::Local.python_helper(bootstrap::FILENAME, bootstrap::PROGRAM);
    let prepared = bootstrap::prepare_bootstrap(command, &request).unwrap();
    let output = run_prepared(prepared, None).unwrap();
    assert_eq!(output, b"report");
}

#[cfg(unix)]
#[test]
fn dropping_tunnel_stops_ssh_helpers_without_opening_network_connections() {
    let root = std::env::temp_dir().join(format!("velune-tunnel-{}", unique_name().unwrap()));
    fs::create_dir(&root).unwrap();
    let binary = root.join("ssh");
    fs::write(
        &binary,
        r#"#!/bin/sh
mode=verify
while [ "$#" -gt 0 ]; do
  case "$1" in
    -M) mode=master ;;
    -O) mode=forward ;;
    -S) shift; socket=$1 ;;
  esac
  shift
done
case "$mode" in
  master)
    (trap '' TERM; exec /bin/sleep 60) &
    echo $! > "${0%/*}/descendant"
    touch "$socket"
    wait ;;
  forward) echo 32123 ;;
  verify)
    cat > "${0%/*}/verify-frame"
    [ ! -f "${0%/*}/reject" ] ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let ssh = SshTarget {
        binary,
        destination: "synthetic".into(),
        port: None,
    };
    let tunnel = LoopbackTunnel::open(
        &ExecutionTarget::Ssh(ssh.clone()),
        "http://127.0.0.1:12345/v1",
    )
    .unwrap();
    assert_eq!(tunnel.endpoint(), "http://127.0.0.1:32123/v1");
    let descendant: u32 = fs::read_to_string(root.join("descendant"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    drop(tunnel);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let output = velune_process::command("ps")
            .args(["-p", &descendant.to_string(), "-o", "stat="])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || state.trim().is_empty() || state.trim().starts_with('Z') {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "SSH helper remained active after tunnel drop"
        );
        thread::sleep(Duration::from_millis(20));
    }
    fs::write(root.join("reject"), []).unwrap();
    fs::remove_file(root.join("verify-frame")).unwrap();
    let target = ExecutionTarget::ClaudeCage(ClaudeCageTarget {
        allow_host_loopback_tunnel: true,
        ..ClaudeCageTarget::new(ssh)
    });
    assert!(LoopbackTunnel::open(&target, "http://127.0.0.1:12345/v1").is_err());
    let frame = fs::read_to_string(root.join("verify-frame")).unwrap();
    let frame = frame.strip_prefix(super::bootstrap::PROGRAM).unwrap();
    let (_, request) = frame.split_once('\n').unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(request).unwrap(),
        json!({"operation":"verify_loopback","port":32123})
    );
    fs::remove_dir_all(root).unwrap();
}

fn example_ssh() -> SshTarget {
    SshTarget {
        binary: std::env::current_exe().unwrap(),
        destination: "test-guest".into(),
        port: None,
    }
}

#[test]
fn environment_capabilities_and_loopback_policy() {
    let ssh = example_ssh();
    let cage = ClaudeCageTarget::new(ssh.clone());
    let endpoint = "http://127.0.0.1:8001/api";
    let local = ExecutionTarget::Local;
    let local_caps = RuntimeCapabilities {
        hosting_mode: RuntimeHostingMode::OpenHost,
        process_execution: true,
        interactive_stdio: true,
        native_file_access: true,
        workspace_paths: WorkspacePaths::Host,
        probe_environment: true,
        start_environment: false,
        stop_environment: false,
        restart_environment: false,
        resize_compute: false,
        supports_proxy: true,
        supports_timezone: true,
        supports_locale: true,
        environment_to_host_loopback: EnvironmentToHostLoopback::Direct,
        host_to_environment_ports: HostToEnvironmentPorts::Direct,
        external_activity_observation: true,
    };
    assert_eq!(local.capabilities(), local_caps);
    assert_eq!(
        LoopbackTunnel::open(&local, endpoint).unwrap().endpoint(),
        endpoint
    );
    let ssh_caps = RuntimeCapabilities {
        workspace_paths: WorkspacePaths::Posix,
        environment_to_host_loopback: EnvironmentToHostLoopback::ReverseTunnel,
        host_to_environment_ports: HostToEnvironmentPorts::Unsupported,
        external_activity_observation: false,
        ..local_caps
    };
    assert_eq!(ExecutionTarget::Ssh(ssh).capabilities(), ssh_caps);
    let default = ExecutionTarget::ClaudeCage(cage.clone());
    assert_eq!(
        default.capabilities(),
        RuntimeCapabilities {
            environment_to_host_loopback: EnvironmentToHostLoopback::Unsupported,
            ..ssh_caps
        }
    );
    assert!(matches!(
        LoopbackTunnel::open(&default, endpoint),
        Err(Error::UnsupportedHostLoopback)
    ));
    let opted_in = ExecutionTarget::ClaudeCage(ClaudeCageTarget {
        allow_host_loopback_tunnel: true,
        ..cage
    });
    assert_eq!(opted_in.capabilities(), ssh_caps);
}

#[test]
fn remote_path_rules_are_independent_of_the_host() {
    let target = ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(example_ssh()));
    for path in [
        "relative",
        r"C:\Users\guest",
        r"\\server\share",
        "/bad\0path",
    ] {
        assert!(target.validate_path(Path::new(path)).is_err());
    }
    let root = Path::new("/project");
    target.validate_path(root).unwrap();
    let path = target.join_path(root, Path::new(r"dot\name/file"));
    assert_eq!(path.as_os_str(), r"/project/dot\name/file");
}

#[test]
fn resource_identity_excludes_inspection_and_forwarding_policy() {
    let ssh = SshTarget {
        binary: "/bin/ssh".into(),
        ..example_ssh()
    };
    let original = ExecutionTarget::Ssh(ssh.clone());
    assert_eq!(
        original.target_identity_key(),
        "ssh-e6a1c7b47a20d02397922ae1983f6a708e34d921fbe926780f8455add90a9e6b"
    );
    assert_eq!(
        original.target_identity_key(),
        ExecutionTarget::Ssh(SshTarget {
            binary: "/other/ssh".into(),
            ..ssh.clone()
        })
        .target_identity_key()
    );
    for destination in ["other-guest", "other-user@test-guest"] {
        assert_ne!(
            original.target_identity_key(),
            ExecutionTarget::Ssh(SshTarget {
                destination: destination.into(),
                ..ssh.clone()
            })
            .target_identity_key()
        );
    }
    let other_port = ExecutionTarget::Ssh(SshTarget {
        port: Some(2222),
        ..ssh.clone()
    });
    assert_ne!(
        original.target_identity_key(),
        other_port.target_identity_key()
    );
    let cage = ClaudeCageTarget::new(ssh);
    let first = ExecutionTarget::ClaudeCage(cage.clone()).target_identity_key();
    assert_ne!(first, original.target_identity_key());
    assert_eq!(
        first,
        ExecutionTarget::ClaudeCage(ClaudeCageTarget {
            ssh: SshTarget {
                binary: "/other/ssh".into(),
                ..cage.ssh.clone()
            },
            allow_host_loopback_tunnel: true,
            cage_binary: Some("/bin/cage".into()),
            ..cage.clone()
        })
        .target_identity_key()
    );
    assert_ne!(
        first,
        ExecutionTarget::ClaudeCage(ClaudeCageTarget {
            profile_or_instance: Some("other".into()),
            ..cage
        })
        .target_identity_key()
    );
    assert_eq!(
        serde_json::to_value(&original).unwrap(),
        json!({"kind":"ssh","ssh":{"binary":"/bin/ssh","destination":"test-guest","port":null}})
    );
}

#[cfg(unix)]
#[test]
fn cage_installs_resources_and_manages_files_in_the_guest() {
    use velune_test_support::TempRoot;
    let dir = TempRoot::new("cage-files");
    let ssh = SshTarget {
        binary: dir.executable(
            "ssh",
            "#!/bin/sh\nfor last do :; done\nexec /bin/sh -c \"$last\"\n",
        ),
        ..example_ssh()
    };
    let cage = ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh));
    let source = dir.dir("source");
    for name in include_str!("../../resource-scripts.txt").lines() {
        fs::write(source.join(name), name).unwrap();
    }
    let remote = dir.path().join("guest helper's");
    cage.create_dir_all(&remote).unwrap();
    assert!(cage.is_directory(&remote).unwrap());
    install_resources(&cage, &source, &remote).unwrap();
    let helper = remote.join("pi_rpc.mjs");
    assert_eq!(cage.read_file(&helper).unwrap(), b"pi_rpc.mjs");
    cage.write_file_atomic(&helper, b"updated").unwrap();
    assert_eq!(cage.read_file(&helper).unwrap(), b"updated");
    cage.remove_dir_all(&remote).unwrap();
    assert!(!cage.path_exists(&helper).unwrap());
}
