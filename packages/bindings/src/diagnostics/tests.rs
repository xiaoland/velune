use crate::{BindingError, BindingOptions, VeluneApplication};
use serde_json::Value;
use velune_application_api::FailureClass;
use velune_application_api::{
    AgentRuntimeCredential, Command, ComposedTurn, RuntimeComposerChoices, SendQueueOperation,
};
use velune_test_support::TempRoot;

mod recovery;

fn open(root: &TempRoot) -> std::sync::Arc<VeluneApplication> {
    VeluneApplication::open(BindingOptions {
        home_directory: root.to_string_lossy().into_owned(),
        resources_directory: root.to_string_lossy().into_owned(),
    })
    .unwrap()
}

fn logs(root: &TempRoot, app: &VeluneApplication) -> String {
    assert!(app.diagnostics.telemetry.flush());
    std::fs::read_dir(root.join("logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect()
}

fn operation_id(error: BindingError) -> String {
    let BindingError::Diagnostic { operation_id, .. } = error;
    operation_id
}

fn failure(logs: &str, id: &str) -> Value {
    logs.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| {
            event["fields"]["event"] == "operation_failed"
                && (event["span"]["velune.operation.id"] == id
                    || event["fields"]["velune.operation.id"] == id)
        })
        .unwrap_or_else(|| panic!("missing operation_failed for {id}"))
}

#[test]
fn missing_runtime_reports_the_cause_inputs_and_recovery_to_the_client() {
    let root = TempRoot::new("diagnostic-missing-runtime");
    let app = open(&root);
    let runtime_id = "diagnostic-missing-runtime-id";
    let error = app
        .set_runtime_composer_choices(RuntimeComposerChoices {
            runtime_id: runtime_id.into(),
            runtime_type: velune_application_api::RuntimeKind::Pi,
            last_chosen: velune_application_api::TurnChoice {
                effort: Some("high".into()),
                ..Default::default()
            },
        })
        .unwrap_err();
    let BindingError::Diagnostic { operation_id, .. } = &error;
    let event = failure(&logs(&root, &app), operation_id);
    let fields = &event["fields"];
    let chain: Value = serde_json::from_str(fields["error.chain"].as_str().unwrap()).unwrap();
    let origin = chain.as_array().unwrap().last().expect("failure cause");
    assert!(
        origin["code.file.path"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(origin["code.line.number"].as_u64().is_some_and(|n| n > 0));
    for key in ["code.file.path", "code.line.number"] {
        assert_eq!(fields[key], origin[key], "{key}");
    }
    assert_eq!(fields["runtime_id"], runtime_id);
    let input = fields["operation.input"].as_str().unwrap();
    assert!(
        input.contains(runtime_id) && input.contains("high"),
        "{input}"
    );

    let copy = assert_failure_class(&app, &root, error, FailureClass::NotFound);
    assert_eq!(copy.title.template, "保存代理的选择");
    assert!(
        copy.recovery
            .contains(&velune_application_api::RecoveryAction::Refresh)
    );
}

#[test]
fn diagnostic_failed_commands_keep_targets_without_sensitive_inputs() {
    let root = TempRoot::new("diagnostic-private-inputs");
    let app = open(&root);
    // Closing the isolated core forces every command down the same failure path,
    // without running any of the synthetic commands or using real credentials.
    app.shutdown().unwrap();
    let canary = "SENSITIVE-CANARY";
    let target = "safe-diagnostic-target";

    let cases = resource_inputs(canary, target)
        .into_iter()
        .chain(runtime_inputs(canary, target))
        .chain(turn_and_credential_inputs(canary, target));
    let ids: Vec<_> = cases
        .map(|(command, has_target)| {
            (
                operation_id(
                    app.request("diagnostic_private_input", command)
                        .err()
                        .expect("closed core should reject the command"),
                ),
                has_target,
            )
        })
        .collect();
    let logs = logs(&root, &app);
    assert!(!logs.contains(canary) && !logs.contains("U0VOU0lUSVZFLUNBTkFSWQ=="));
    for (id, has_target) in ids {
        let event = failure(&logs, &id);
        let input = event["fields"]["operation.input"]
            .as_str()
            .unwrap_or_else(|| panic!("missing safe input projection for {id}"));
        assert!(input.len() <= 4096);
        assert_eq!(input.contains(target), has_target, "{input}");
    }
}

use velune_application_api as api;

fn resource_inputs(canary: &str, target: &str) -> Vec<(Command, bool)> {
    let settings = || [("runtimeId".into(), canary.into())].into();
    let seed = || api::ComposerInputContent {
        text: canary.into(),
        attachments: vec![],
    };
    vec![
        (
            Command::UpsertWorkspace {
                workspace: api::LogicalWorkspaceInput {
                    id: Some(target.into()),
                    name: "fixture".into(),
                    description: None,
                    default_branch: None,
                    repository_url: Some(canary.into()),
                },
            },
            true,
        ),
        (
            Command::ProvisionRuntimeWorkspace {
                runtime_id: target.into(),
                request: api::WorkspaceProvisionRequest::GitClone {
                    name: None,
                    repo_url: canary.into(),
                    target_path: "/fixture".into(),
                    git_ref: None,
                },
            },
            true,
        ),
        (
            Command::AttachWorkspaceProjection {
                workspace_id: target.into(),
                runtime_id: target.into(),
                runtime_workspace_id: None,
                provision: Some(api::WorkspaceProvisionRequest::GitClone {
                    name: None,
                    repo_url: canary.into(),
                    target_path: "/fixture".into(),
                    git_ref: None,
                }),
                branch: None,
                read_only: false,
            },
            true,
        ),
        (
            Command::SetAcpSessionConfig {
                runtime_id: target.into(),
                conversation_id: target.into(),
                config_id: target.into(),
                value: api::AcpConfigValue::Select(canary.into()),
            },
            true,
        ),
        (
            Command::ManageComposerInputs {
                operation: api::ComposerInputOperation::Ensure {
                    context: api::ComposerContextKey::NewConversation,
                    input_id: target.into(),
                    seed: seed(),
                },
            },
            true,
        ),
        (
            Command::ManageComposerInputs {
                operation: api::ComposerInputOperation::Save {
                    input_id: target.into(),
                    expected_revision: None,
                    content: seed(),
                },
            },
            true,
        ),
        (
            Command::ManageScheduledTasks {
                operation: api::ScheduledTasksOperation::Save {
                    task: api::ScheduledTask {
                        id: target.into(),
                        revision: 0,
                        name: canary.into(),
                        prompt: canary.into(),
                        rrule: "FREQ=DAILY".into(),
                        time_zone: "UTC".into(),
                        status: api::ScheduledTaskStatus::Paused,
                        target: api::ScheduledTarget::ExistingConversation {
                            runtime_id: target.into(),
                            conversation_id: target.into(),
                        },
                        model: None,
                        effort: None,
                        permission_mode: None,
                        notify_only_failures: false,
                        next_run_at_unix_ms: None,
                        source: None,
                        issue: None,
                    },
                },
            },
            true,
        ),
        (
            Command::SaveResourceTemplate {
                template: api::ResourceTemplate {
                    origin: None,
                    id: target.into(),
                    name: canary.into(),
                    content: api::ResourceTemplateContent::Instructions {
                        body: canary.into(),
                    },
                },
            },
            true,
        ),
        (
            Command::SaveResourceTemplate {
                template: api::ResourceTemplate {
                    origin: None,
                    id: target.into(),
                    name: canary.into(),
                    content: api::ResourceTemplateContent::Skill {
                        files: vec![api::TemplateSkillFile {
                            path: canary.into(),
                            bytes: canary.as_bytes().to_vec(),
                            executable: false,
                        }],
                    },
                },
            },
            true,
        ),
        (
            Command::SaveResourceTemplate {
                template: api::ResourceTemplate {
                    origin: None,
                    id: target.into(),
                    name: canary.into(),
                    content: api::ResourceTemplateContent::Mcp {
                        transport: api::TemplateMcpTransport::Stdio {
                            command: canary.into(),
                            args: vec![canary.into()],
                            env: settings(),
                            cwd: None,
                        },
                        timeout_seconds: None,
                    },
                },
            },
            true,
        ),
    ]
}

fn runtime_inputs(canary: &str, target: &str) -> Vec<(Command, bool)> {
    let settings = || [("runtimeId".into(), canary.into())].into();
    let runtime = || api::RuntimeInstance {
        enabled: true,
        id: target.into(),
        name: canary.into(),
        type_id: api::RuntimeKind::Acp,
        gateway_id: target.into(),
        settings: settings(),
    };
    let agent = || api::AgentRuntime {
        id: target.into(),
        name: canary.into(),
        spec: api::RuntimeEnvironmentSpec::CloudflareSandbox {
            endpoint_url: canary.into(),
            sandbox_id: target.into(),
            managed_home_root: None,
            remote_resources_directory: None,
        },
        environment_settings: Default::default(),
        built_in: false,
        enabled: true,
    };
    let launch = || api::AcpLaunch {
        args: vec![canary.into()],
        environment: settings(),
    };
    vec![
        (
            Command::RedetectRuntimeExecutable {
                runtime: runtime(),
                field: api::ExecutableField::Binary,
            },
            true,
        ),
        (Command::UpsertRuntime { runtime: runtime() }, true),
        (
            Command::UpsertRuntimeWithExecution {
                runtime: runtime(),
                execution: Default::default(),
            },
            true,
        ),
        (
            Command::UpsertAcpRuntime {
                runtime: runtime(),
                execution: Default::default(),
                launch: launch(),
            },
            true,
        ),
        (
            Command::UpsertAgentHarness {
                harness: api::AgentHarnessInput {
                    id: target.into(),
                    name: canary.into(),
                    enabled: true,
                    type_id: api::RuntimeKind::Acp,
                    gateway_id: target.into(),
                    runtime_id: target.into(),
                    home: api::HarnessHomePolicy::Inherit,
                    settings: settings(),
                    launch: Some(launch()),
                },
            },
            true,
        ),
        (Command::UpsertAgentRuntime { runtime: agent() }, true),
        (Command::ProbeAgentRuntimeDraft { runtime: agent() }, true),
        (
            Command::ProbeAgentRuntimeDraftWithCredential {
                runtime: agent(),
                auth_token: Some(AgentRuntimeCredential::new(canary.into())),
            },
            true,
        ),
        (
            Command::ConfigureAgentRuntime {
                runtime_id: target.into(),
                settings: api::RuntimeEnvironmentSettings {
                    proxy: Some(api::RuntimeProxySettings {
                        http_proxy: Some(canary.into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
            true,
        ),
        (
            Command::ReplyRuntimeInteraction {
                runtime_id: target.into(),
                conversation_id: target.into(),
                interaction_id: target.into(),
                reply: api::conversation::RuntimeInteractionReply::Answers {
                    answers: vec![api::conversation::InteractionAnswer {
                        question_id: target.into(),
                        values: vec![canary.into()],
                    }],
                },
            },
            true,
        ),
        (
            Command::SaveProvider {
                gateway_id: target.into(),
                provider: api::ProviderDraft {
                    id: target.into(),
                    name: canary.into(),
                    protocol: api::Protocol::Responses,
                    endpoint: canary.into(),
                    execution_backend: api::ExecutionBackend::Http,
                    request_profile: api::RequestProfile::Native,
                    authentication_source: api::ProviderAuthenticationSource::ApiKey,
                    quota_source: api::ProviderQuotaSource::None,
                    models: vec![],
                    budget: None,
                    quota_limits: vec![],
                    codex_client_version: None,
                    enabled: true,
                },
                authentication_edit: api::AuthenticationEdit::SetApiKey {
                    value: canary.into(),
                },
                quota_authentication_edit: Some(api::QuotaAuthenticationEdit::SetAccessKey {
                    access_key_id: canary.into(),
                    secret_access_key: canary.into(),
                    confirmed: false,
                }),
            },
            true,
        ),
        (
            Command::SaveProviderBilling {
                gateway_id: target.into(),
                provider_id: target.into(),
                configuration: None,
                authentication_edit: api::BillingAuthenticationEdit::SetApiKey {
                    value: canary.into(),
                },
                confirmed: true,
            },
            true,
        ),
    ]
}

fn turn_and_credential_inputs(canary: &str, target: &str) -> Vec<(Command, bool)> {
    let turn = || ComposedTurn {
        ignore_daily_limit: false,
        text: canary.into(),
        effort: Some("high".into()),
        permission_mode: None,
        attachments: vec![canary.into()],
    };
    vec![
        (
            Command::EditMessage {
                submission_id: None,
                runtime_id: target.into(),
                conversation_id: target.into(),
                message_id: target.into(),
                placement: api::conversation::EditPlacement::InPlace,
                target_runtime_id: None,
                expected_revision: None,
                selection: None,
                turn: turn(),
            },
            true,
        ),
        (
            Command::SetComposerDraft {
                conversation_id: target.into(),
                text: canary.into(),
            },
            true,
        ),
        (
            Command::SearchConversations {
                text: canary.into(),
            },
            false,
        ),
        (
            Command::UploadComposerAttachment {
                name: canary.into(),
                bytes: canary.as_bytes().to_vec(),
            },
            false,
        ),
        (
            Command::UploadAttachment {
                name: canary.into(),
                bytes: canary.as_bytes().to_vec(),
            },
            false,
        ),
        (
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: target.into(),
                conversation_id: target.into(),
                target_runtime_id: target.into(),
                selection: None,
                turn: turn(),
            },
            true,
        ),
        (
            Command::SendCurrentTurn {
                source_runtime_id: target.into(),
                conversation_id: target.into(),
                turn: turn(),
            },
            true,
        ),
        (
            Command::SendPreparedHandoff {
                source_runtime_id: target.into(),
                conversation_id: target.into(),
                target_runtime_id: target.into(),
                selection: None,
                turn: turn(),
                prepared_token: canary.into(),
            },
            true,
        ),
        (
            Command::QueueHandoffSummary {
                submission_id: None,
                source_runtime_id: target.into(),
                conversation_id: target.into(),
                target_runtime_id: target.into(),
                selection: None,
                summary_model: None,
                effort: None,
                turn: turn(),
            },
            true,
        ),
        (
            Command::SteerTurn {
                submission_id: None,
                runtime_id: target.into(),
                conversation_id: target.into(),
                turn: turn(),
                target_runtime_id: None,
            },
            true,
        ),
        (
            Command::SendSideChat {
                submission_id: None,
                side_chat_id: target.into(),
                target_runtime_id: target.into(),
                selection: None,
                turn: turn(),
            },
            true,
        ),
        (
            Command::EditSendQueue {
                submission_id: None,
                runtime_id: target.into(),
                conversation_id: target.into(),
                operation: SendQueueOperation::Edit {
                    id: target.into(),
                    text: canary.into(),
                },
            },
            true,
        ),
        (
            Command::CreateConversationWithTurn {
                runtime_id: target.into(),
                cwd: None,
                temporary: false,
                project: None,
                selection: None,
                first_turn: velune_application_api::FirstTurn {
                    submission_id: None,
                    target_runtime_id: target.into(),
                    turn: turn(),
                    composer: None,
                },
            },
            true,
        ),
        (
            Command::SetAgentRuntimeCredential {
                runtime_id: target.into(),
                token: AgentRuntimeCredential::new(canary.into()),
            },
            true,
        ),
        (
            Command::ListCloudflareSandboxes {
                endpoint_url: canary.into(),
                auth_token: Some(AgentRuntimeCredential::new(canary.into())),
                runtime_id: Some(target.into()),
            },
            true,
        ),
        (
            Command::ReplyAuthentication {
                prompt_id: target.into(),
                value: canary.into(),
            },
            true,
        ),
        (
            Command::ApplyProviderImport {
                gateway_id: target.into(),
                runtime_id: target.into(),
                preview_token: canary.into(),
                selections: vec![],
                replace_existing: false,
            },
            true,
        ),
        (
            Command::ReadRuntimeDiscoveryHints {
                user_home: canary.into(),
                overrides: [("runtime_id".into(), canary.into())].into(),
            },
            false,
        ),
        (
            Command::RunRuntimeCommand {
                request: velune_application_api::WorkspaceCommandRequest {
                    runtime_id: target.into(),
                    workspace_id: Some(target.into()),
                    runtime_path: None,
                    argv: vec![canary.into()],
                    environment: [("runtimeId".into(), canary.into())].into(),
                    timeout_ms: None,
                    stdin: Some(canary.into()),
                },
            },
            true,
        ),
    ]
}

fn assert_failure_class(
    app: &VeluneApplication,
    root: &TempRoot,
    error: BindingError,
    class: velune_application_api::FailureClass,
) -> velune_application_api::UserFacing {
    let BindingError::Diagnostic {
        failure_class,
        user_facing: copy,
        operation_id: id,
        ..
    } = error;
    assert_eq!(failure_class, class);
    let event = failure(&logs(root, app), &id);
    assert_eq!(event["fields"]["error.type"], class.as_str());
    let stored = app
        .diagnostics
        .telemetry
        .problems("test")
        .unwrap()
        .into_iter()
        .find(|problem| problem.operation_id.as_deref() == Some(id.as_str()))
        .unwrap();
    assert_eq!(stored.failure_class, class);
    assert_eq!(stored.title.as_ref(), Some(&copy.title));
    assert_eq!(stored.explanation.as_ref(), Some(&copy.explanation));
    assert_eq!(stored.recovery.as_ref(), Some(&copy.recovery));
    *copy
}

#[test]
fn failure_class_invalid_client_request_is_defect() {
    use velune_application_api::{DataCursor, DataTopic};
    let root = TempRoot::new("class-duplicate-data-watch");
    let app = open(&root);
    let duplicate = DataCursor {
        topic: DataTopic::ProviderAccount,
        cursor: 0,
    };
    let error = app
        .await_changes_with_data(None, None, Vec::new(), vec![duplicate; 2], 0)
        .unwrap_err();
    let copy = assert_failure_class(&app, &root, error, FailureClass::Defect);
    assert_eq!(
        copy.explanation.template,
        "这是 Velune 的问题，不是你的操作有误。"
    );
    assert_eq!(
        copy.recovery,
        [velune_application_api::RecoveryAction::CopyDiagnostics]
    );
}

#[test]
fn failure_class_full_change_wait_queue_is_busy() {
    let root = TempRoot::new("class-full-change-waits");
    let app = open(&root);
    let start = std::sync::Barrier::new(40);
    let errors = std::thread::scope(|scope| {
        let jobs = (0..40)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    app.await_changes(None, None, Vec::new(), 2_500)
                })
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .filter_map(|job| job.join().unwrap().err())
            .collect::<Vec<_>>()
    });
    let log = logs(&root, &app);
    let problems = app.diagnostics.telemetry.problems("test").unwrap();
    assert!(
        !errors.is_empty(),
        "at least one request must exceed the simultaneous wait limit"
    );
    // Replay coalesces identical failures. Each request must still have its own event.
    for error in &errors {
        let BindingError::Diagnostic {
            operation_id,
            failure_class,
            ..
        } = error;
        assert_eq!(*failure_class, FailureClass::Busy);
        assert_eq!(failure(&log, operation_id)["fields"]["error.type"], "busy");
    }
    let error = errors
        .into_iter()
        .find(|error| {
            matches!(error, BindingError::Diagnostic { operation_id, .. }
                if problems.iter().any(|problem| problem.operation_id.as_ref() == Some(operation_id)))
        })
        .expect("the coalesced problem retains one of the busy operation IDs");
    let copy = assert_failure_class(&app, &root, error, FailureClass::Busy);
    assert_eq!(
        copy.explanation.template,
        "还有工作正在进行。请等它结束后重试。"
    );
}

#[test]
fn explicit_class_survives_diagnostics() {
    let root = TempRoot::new("explicit-failure-class");
    let app = open(&root);
    let failure =
        velune_application_api::Failure::new(FailureClass::Busy, "当前仍在运行").with_code("busy");
    let error = app
        .diagnostics
        .run_command(
            "bindings.await_changes",
            None,
            Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: Vec::new(),
                topics: Vec::new(),
                wait_ms: 0,
            },
            |_| -> Result<(), _> { Err(failure.into()) },
        )
        .unwrap_err();
    let copy = assert_failure_class(&app, &root, error, FailureClass::Busy);
    assert_eq!(
        copy.explanation.template,
        "还有工作正在进行。请等它结束后重试。"
    );
}

#[test]
fn record_borne_failure_gets_class_copy_and_leaves_the_title_to_the_client() {
    use velune_application_api::{Failure, RecoveryAction};
    let failure = Failure::new(FailureClass::Stale, "已读状态已变化")
        .with_code("read_state_conflict")
        .into_details();
    assert_eq!(
        crate::classify_failure(failure.clone()),
        FailureClass::Stale
    );
    let copy = crate::failure_user_facing(failure);
    assert_eq!(copy.title.template, "操作");
    assert_eq!(copy.explanation.template, "状态已改变。请刷新后重试。");
    assert_eq!(
        copy.recovery,
        [RecoveryAction::Refresh, RecoveryAction::Retry]
    );
}

mod history_locator;
