use super::*;

#[test]
fn pi_command_failures_distinguish_rejection_from_operation_failure() {
    let rejected = Error::context(
        "Pi 输入回执",
        velune_agent_runtime::Error::CommandRejected("synthetic rejection".into()),
    );
    assert_eq!(rejected.class(), FailureClass::RejectedInput);
    let failed = Error::context(
        "Pi 输入回执",
        velune_agent_runtime::Error::CommandFailed("synthetic failure".into()),
    );
    assert_eq!(failed.class(), FailureClass::Unavailable);
}

#[test]
fn failure_taxonomy_snapshot() {
    use velune_agent_runtime::{
        execution, history, management, provider_source, version::RuntimeKind,
    };

    let json = || serde_json::from_str::<String>("{").unwrap_err();
    let history = history::index(&history::HistoryConfig {
        kind: RuntimeKind::Pi,
        execution: Default::default(),
        environment_settings: Default::default(),
        os_home: None,
        binary: Default::default(),
        node_binary: Default::default(),
        resources_directory: Default::default(),
        root: Default::default(),
        home: Default::default(),
    })
    .expect_err("Pi does not use this history index");
    let source = provider_source::validate_source(&provider_source::Source {
        kind: "invalid".into(),
        harness_type_id: "invalid".into(),
        source_instance_id: None,
        provider_id: None,
        settings: Default::default(),
    })
    .unwrap_err();
    let management = management::read(
        &management::Config {
            runtime: RuntimeKind::Pi,
            execution: Default::default(),
            os_home: None,
            agent_dir: None,
            cwd: None,
        },
        &management::ResourceKey {
            kind: management::ResourceKind::NativeAgentDefinitions,
            scope: management::ResourceScope::User,
            path: "fixture".into(),
        },
    )
    .expect_err("Pi does not support this resource");
    let execution = Error::context("执行工作区命令", execution::Error::UnsupportedHostLoopback);
    let cases = [
        (Error::invalid("内部参数无效"), "invalid", "defect"),
        (
            Error::rejected_input("会话名称", "名称为空"),
            "invalid",
            "rejected_input",
        ),
        (Error::not_found("会话", "fixture"), "invalid", "not_found"),
        (
            Error::unsupported("不支持此操作".into()),
            "unsupported",
            "unsupported",
        ),
        (Error::busy(), "busy", "busy"),
        (Error::outstanding_work(), "outstanding_work", "busy"),
        (std::io::Error::other("fixture").into(), "io", "io"),
        (json().into(), "contract", "defect"),
        (history.into(), "unsupported_provider", "unsupported"),
        (source.into(), "invalid_source", "defect"),
        (management.into(), "unsupported", "unsupported"),
        (execution, "invalid", "unsupported"),
        (
            Error::executable(HarnessExecutableHealth::unknown("fixture")),
            "unknown",
            "defect",
        ),
        (
            Error::after_delivery("fixture"),
            "message_delivery_accepted",
            "unavailable",
        ),
        (
            Error::operation_indeterminate("fixture"),
            "runtime_operation_indeterminate",
            "outcome_unknown",
        ),
        (
            Error::operation_completed("fixture"),
            "runtime_operation_completed",
            "stale",
        ),
    ];
    for (error, code, class) in cases {
        let failure = Failure::from(error);
        assert_eq!(
            (failure.code.as_str(), failure.class().as_str()),
            (code, class)
        );
    }
    assert_eq!(
        Failure::from(Error::context(
            "保存会话",
            Error::rejected_input("会话名称", "名称为空")
        ))
        .rejected_field
        .as_deref(),
        Some("会话名称")
    );
}

#[test]
fn copy_created_retains_typed_cause_in_public_details() {
    let mut cause = Failure::new(
        FailureClass::Unavailable,
        "synthetic open failed for account demo@example.invalid",
    );
    cause.phase = "fork_prepare".into();
    cause.code = "timeout".into();
    let failure = Failure::from(Error::copy_created(cause));
    assert_eq!(failure.code, "fork_created");
    assert_eq!(failure.phase, "fork_prepare");
    let detail = failure.external_message.as_deref().unwrap();
    assert!(
        detail.contains("timeout") && detail.contains("synthetic open failed"),
        "{detail}"
    );
    assert!(!detail.contains("demo@example.invalid"));
    let wire = velune_mcp::diagnostic(failure).details.unwrap();
    assert_eq!(wire["cause"]["phase"], "fork_prepare");
    assert_eq!(wire["cause"]["code"], "fork_created");
    assert!(
        wire["cause"]["external_message"]
            .as_str()
            .unwrap()
            .contains("timeout")
    );
}

#[test]
fn indeterminate_operations_keep_native_json_and_ansi_only_in_diagnostics() {
    let raw = "\x1b[31m{\"code\":-32000,\"message\":\"请检查适配器版本与配置\"}\x1b[0m";
    for error in [
        Error::operation_indeterminate(raw),
        Error::copy_created(raw),
    ] {
        let failure = Failure::from(error);
        assert!(!failure.message.contains('{'));
        assert!(!failure.message.chars().any(char::is_control));
        assert!(!failure.message.contains("请检查适配器版本与配置"));
        assert!(
            failure
                .diagnostics
                .chain_json(&failure.message)
                .contains("-32000")
        );
    }
}

#[test]
fn diagnostic_question_mark_and_context_preserve_origin_and_layers() {
    fn read(expected: &mut u32) -> Result<(), Error> {
        *expected = line!() + 1;
        Err(std::io::Error::other("synthetic read failure"))?;
        Ok(())
    }

    let mut line = 0;
    let cause = read(&mut line).unwrap_err();
    let inner = Error::context("read settings", cause);
    let failure = Failure::from(Error::context("open workspace", inner));
    let origin = failure.diagnostics.origin().unwrap();
    assert_eq!((origin.file(), origin.line()), (file!(), line));
    let chain: serde_json::Value =
        serde_json::from_str(&failure.diagnostics.chain_json(&failure.message)).unwrap();
    assert_eq!(chain[0]["message"], "open workspace");
    assert_eq!(chain[1]["message"], "read settings");
    assert_eq!(chain[2]["code.line.number"], line);
    assert!(
        chain[2]["message"]
            .as_str()
            .unwrap()
            .contains("synthetic read failure")
    );
}

#[test]
fn busy_preserves_its_code_instead_of_generic_invalid() {
    let busy = Failure::from(Error::busy());
    assert_eq!(busy.class(), FailureClass::Busy);
    assert_eq!(busy.code, "busy");
    assert_eq!(
        Failure::from(Error::invalid("local validation")).code,
        "invalid"
    );
}
