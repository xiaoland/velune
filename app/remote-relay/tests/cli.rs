use std::{
    fs,
    process::{Command, Output},
};

struct Setup {
    dir: tempfile::TempDir,
    mcp: String,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("state")).unwrap();
        fs::write(
            root.join("relay.toml"),
            r#"
http_bind_addr = "127.0.0.1:0"
enable_metrics = false
[access]
shared_token = ["fixture-relay-token"]
"#,
        )
        .unwrap();
        for (name, secret) in [
            ("oauth", "fixture-oauth-secret"),
            ("relay", "fixture-relay-token\n"),
            ("webhook", "fixture-webhook-key-at-least-32-bytes"),
        ] {
            fs::write(root.join(name), secret).unwrap();
        }
        let mcp = format!(
            r#"
listen = "127.0.0.1:0"
resource = "https://relay.example.test/mcp"
issuer = "https://oauth.example.test"
introspection_url = "https://oauth.example.test/introspect"
introspection_client_id = "fixture-client"
introspection_secret_file = "oauth"
allowed_subject = "fixture-account"
required_scope = "velune"
state_dir = {:?}
relay_url = "https://relay.example.test/"
relay_token_file = "relay"
[devices]
mac = "{}"

[event_webhooks.fixture]
url = "https://receiver.example.test/events"
secret_file = "webhook"
"#,
            root.join("state"),
            "a".repeat(64)
        );
        Self { dir, mcp }
    }

    fn command(&self) -> Command {
        let mut command = velune_process::command(env!("CARGO_BIN_EXE_velune-relay"));
        command.current_dir(self.dir.path());
        command
    }

    fn write_mcp(&self, config: &str) {
        fs::write(self.dir.path().join("mcp.toml"), config).unwrap();
    }

    fn check(&self, config: &str) -> Output {
        self.write_mcp(config);
        self.command()
            .args([
                "--config-path",
                "relay.toml",
                "--mcp-config",
                "mcp.toml",
                "--check",
            ])
            .output()
            .unwrap()
    }
}

#[test]
fn check_validates_mcp_without_creating_state_or_reading_the_network() {
    let setup = Setup::new();
    let output = setup.check(&setup.mcp);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let array_config = setup.mcp.replace(
        "[devices]\nmac =",
        "[[devices]]\nalias = \"mac\"\ndevice_id =",
    );
    let output = setup.check(&array_config);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_dir(setup.dir.path().join("state"))
            .unwrap()
            .count(),
        0
    );

    for (from, to, error) in [
        (&"a".repeat(64)[..], "not-hex", "device_id"),
        (
            "secret_file = \"oauth\"",
            "secret_file = \"missing\"",
            "introspection_secret_file",
        ),
        (
            "https://relay.example.test/mcp",
            "https://relay.example.test/other",
            "resource must end in /mcp",
        ),
        (
            "https://relay.example.test/\"",
            "https://relay.example.test/path\"",
            "relay_url",
        ),
        (
            "url = \"https://receiver",
            "url = \"http://receiver",
            "webhook URL",
        ),
        (
            "secret_file = \"webhook\"",
            "secret_file = \"relay\"",
            "at least 32 bytes",
        ),
    ] {
        let output = setup.check(&setup.mcp.replace(from, to));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success() && stderr.contains(error),
            "{stderr}"
        );
        assert!(
            !stderr.contains("fixture-oauth-secret") && !stderr.contains("fixture-relay-token")
        );
    }
    assert_eq!(
        fs::read_dir(setup.dir.path().join("state"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn print_gateway_id_reuses_the_private_identity() {
    let setup = Setup::new();
    setup.write_mcp(&setup.mcp);
    let print = || {
        let output = setup
            .command()
            .args(["print-gateway-id", "--mcp-config", "mcp.toml"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let key = print();
    assert_eq!(key.len(), 65);
    assert_eq!(key[64], b'\n');
    assert!(
        key[..64]
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
    let identity = setup.dir.path().join("state/gateway-identity.json");
    let stored = fs::read(&identity).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&identity).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(key, print());
    assert_eq!(stored, fs::read(&identity).unwrap());

    fs::write(&identity, "invalid existing identity").unwrap();
    let output = setup
        .command()
        .args(["print-gateway-id", "--mcp-config", "mcp.toml"])
        .output()
        .unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
    assert_eq!(fs::read(identity).unwrap(), b"invalid existing identity");
}

#[test]
fn legacy_cli_still_accepts_version_and_top_level_flags() {
    let setup = Setup::new();
    let version = setup.command().arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        version.stdout,
        concat!("velune-relay ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    );
    assert!(
        setup
            .command()
            .args(["--config-path", "relay.toml", "--check"])
            .status()
            .unwrap()
            .success()
    );

    for args in [&[][..], &["--mcp-config", "mcp.toml"][..]] {
        let output = setup
            .command()
            .args(["--config-path", "absent.toml"])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("reading relay configuration absent.toml")
        );
    }
    let missing = setup.command().output().unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8(missing.stderr)
            .unwrap()
            .contains("--config-path")
    );
}

#[test]
fn telemetry_check_is_offline_and_never_prints_profile_secrets() {
    let setup = Setup::new();
    let path = setup.dir.path().join("profile.json");
    let config = format!("{}\n[telemetry]\nprofile_file = {:?}\n", setup.mcp, path);
    assert!(!setup.check(&config).status.success());
    for (endpoint, ok) in [
        ("http://127.0.0.1:4317", true),
        ("https://collector.example.test", true),
        ("http://collector.example.test", false),
        (" https://collector.example.test", false),
        ("https://collector.example.test ", false),
        ("https://collec\ttor.example.test", false),
        ("https://user:CANARY@example.test", false),
        ("http://127.0.0.1:4317/?key=CANARY", false),
    ] {
        let profile = serde_json::json!({
            "endpoint": endpoint, "sampleRatio": 1.0,
            "headers": {"authorization":"Bearer CANARY"}
        });
        fs::write(&path, profile.to_string()).unwrap();
        let output = setup.check(&config);
        assert_eq!(output.status.success(), ok, "{output:?}");
        assert!(!format!("{output:?}").contains("CANARY"));
    }
    fs::write(
        &path,
        serde_json::json!({
            "endpoint":"https://collector.example.test","sampleRatio":1.0,
            "headers":{"authorization":"CANARY\ninvalid"}
        })
        .to_string(),
    )
    .unwrap();
    let output = setup.check(&config);
    assert!(!output.status.success() && !format!("{output:?}").contains("CANARY"));
    fs::write(path, "{ \"CANARY\": 1 }").unwrap();
    let output = setup.check(&config);
    assert!(!output.status.success());
    assert!(!format!("{output:?}").contains("CANARY"));
    assert!(!setup.dir.path().join("state/telemetry").exists());
}
