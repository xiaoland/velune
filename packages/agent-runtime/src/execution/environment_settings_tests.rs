use super::*;

const PROXY: &str = "http://test-user:test-password@proxy.example:8080";

fn settings() -> RuntimeEnvironmentSettings {
    RuntimeEnvironmentSettings {
        proxy: Some(RuntimeProxySettings {
            http_proxy: Some(PROXY.into()),
            https_proxy: Some("https://secure.example:443".into()),
            all_proxy: Some("socks5h://fallback.example:1080".into()),
            no_proxy: Some("localhost,127.0.0.1,.internal.example".into()),
        }),
        timezone: Some("Asia/Hong_Kong".into()),
        locale: Some("en_US.UTF-8".into()),
        compute_profile: None,
    }
}

#[test]
fn proxy_values_are_private_in_debug_and_validation_errors() {
    let mut settings = settings();
    assert!(settings.validate().is_ok());
    assert!(!format!("{settings:?}").contains("test-password"));
    assert!(!format!("{settings:?}").contains("internal.example"));
    settings.proxy.as_mut().unwrap().http_proxy = Some("file://test-password".into());
    assert!(
        !settings
            .validate()
            .unwrap_err()
            .to_string()
            .contains("test-password")
    );
}

#[test]
fn rejects_invalid_locale_timezone_and_compute_fields() {
    for settings in [
        RuntimeEnvironmentSettings {
            timezone: Some(" Asia/Hong_Kong".into()),
            ..Default::default()
        },
        RuntimeEnvironmentSettings {
            timezone: Some("".into()),
            ..Default::default()
        },
        RuntimeEnvironmentSettings {
            locale: Some("en_US\nUTF-8".into()),
            ..Default::default()
        },
        RuntimeEnvironmentSettings {
            locale: Some("en_US/UTF-8".into()),
            ..Default::default()
        },
        RuntimeEnvironmentSettings {
            compute_profile: Some(RuntimeComputeProfile {
                memory_mib: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        },
    ] {
        assert!(settings.validate().is_err());
    }
}

#[test]
fn remote_launch_environment_has_aliases_and_preserves_nonempty_overrides() {
    let settings = settings();
    let mut command = velune_process::command("ignored");
    command
        .env("http_proxy", "")
        .env("HTTPS_PROXY", "https://explicit.example")
        .env("LANG", "C")
        .env("TZ", "")
        .env("HARNESS_VALUE", "unchanged");
    let remote = super::super::bootstrap::RemoteCommand::new(&command, &settings).unwrap();
    let remote = serde_json::to_value(remote).unwrap();
    assert_eq!(
        remote["environment"],
        serde_json::json!({
            "HTTP_PROXY": PROXY,
            "http_proxy": PROXY,
            "HTTPS_PROXY": "https://explicit.example",
            "https_proxy": "https://explicit.example",
            "ALL_PROXY": "socks5h://fallback.example:1080",
            "all_proxy": "socks5h://fallback.example:1080",
            "NO_PROXY": "localhost,127.0.0.1,.internal.example",
            "no_proxy": "localhost,127.0.0.1,.internal.example",
            "LANG": "C",
            "LC_ALL": "C",
            "TZ": "Asia/Hong_Kong",
            "HARNESS_VALUE": "unchanged"
        })
    );
}

#[cfg(unix)]
#[test]
fn local_launch_environment_reaches_child_without_disturbing_home_and_overrides() {
    let root = velune_test_support::TempRoot::new("runtime-settings-local");
    let mut command = velune_process::command("/bin/sh");
    command
        .args([
            "-c",
            r#"printf '%s\n' "$HTTP_PROXY" "$http_proxy" "$TZ" "$LANG" "$LC_ALL" "$HOME""#,
        ])
        .env("LANG", "C");
    let bytes = super::super::ExecutionTarget::Local
        .output_with_settings(command, None, Some(root.path()), &settings())
        .unwrap();
    let actual = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(
        actual.lines().collect::<Vec<_>>(),
        [
            PROXY,
            PROXY,
            "Asia/Hong_Kong",
            "C",
            "C",
            root.path().to_str().unwrap()
        ]
    );
}
