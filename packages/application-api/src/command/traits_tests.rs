use super::*;

// Each example pairs a request from an existing client with its observable
// delivery guarantees. Routes and queue choices are private to the service.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Example {
    case: String,
    request: serde_json::Value,
    delivery: DeliveryClass,
    #[serde(default)]
    requires_revision: bool,
    #[serde(default)]
    changes_shared_state: bool,
    #[serde(default)]
    invalidates: Vec<String>,
    runtime: Option<String>,
    conversation: Option<String>,
}

fn examples() -> impl Iterator<Item = Example> {
    include_str!("delivery.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
}

fn request(name: &str) -> serde_json::Value {
    examples()
        .find(|example| example.case == name)
        .unwrap_or_else(|| panic!("missing command fixture {name}"))
        .request
}

#[test]
fn client_requests_keep_their_wire_name_delivery_revision_and_history_guarantees() {
    for example in examples() {
        let name = example.case;
        let command: Command = serde_json::from_value(example.request.clone())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let encoded = serde_json::to_value(&command).unwrap();
        assert_eq!(encoded["command"], example.request["command"], "{name}");
        assert_eq!(command.delivery_class(), example.delivery, "{name}");
        assert_eq!(
            command.requires_revision(),
            example.requires_revision,
            "{name}"
        );
        assert_eq!(
            command.changes_shared_state(),
            example.changes_shared_state,
            "{name}"
        );

        let policy = command.traits();
        for id in ["conversation", "unrelated", "missing"] {
            let expected = example.invalidates.iter().any(|affected| affected == id);
            assert_eq!(
                policy.affects_history(&[id.to_owned()]),
                expected,
                "{name} invalidates {id}"
            );
        }

        let target = policy.operation_target;
        assert_eq!(
            target.map(|t| t.runtime_id),
            example.runtime.as_deref(),
            "{name}"
        );
        assert_eq!(
            target.and_then(|t| t.conversation_id),
            example.conversation.as_deref(),
            "{name}"
        );
    }
}

#[test]
fn background_task_manual_observation_preserves_the_legacy_wire_shape() {
    for (parameters, expected_manual) in [
        (
            serde_json::json!({"runtime_id":"runtime","conversation_id":"conversation"}),
            false,
        ),
        (
            serde_json::json!({"runtime_id":"runtime","conversation_id":"conversation","manual":false}),
            false,
        ),
        (
            serde_json::json!({"runtime_id":"runtime","conversation_id":"conversation","manual":true}),
            true,
        ),
    ] {
        let command: Command = serde_json::from_value(serde_json::json!({
            "command":"readBackgroundTasks","parameters":parameters
        }))
        .unwrap();
        let Command::ReadBackgroundTasks { manual, .. } = &command else {
            panic!("wrong command")
        };
        assert_eq!(*manual, expected_manual);
        let wire = serde_json::to_value(command).unwrap();
        assert_eq!(
            wire["parameters"].get("manual"),
            expected_manual.then_some(&serde_json::Value::Bool(true))
        );
    }
}

#[test]
fn runtime_workspace_wire_payloads_round_trip() {
    for kind in [
        "ListRuntimeWorkspaces",
        "ProvisionRuntimeWorkspace",
        "RemoveRuntimeWorkspace",
        "RefreshRuntimeWorkspace",
    ] {
        let wire = request(kind);
        let command: Command = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(command).unwrap(), wire);
    }

    for json in [
        serde_json::json!({
            "response": "runtimeWorkspaceCatalog",
            "value": {
                "runtimeId": "runtime",
                "capabilities": {
                    "canList": true,
                    "provisionModes": ["hostMount"],
                    "canEdit": true,
                    "canRemove": true,
                    "removeEffect": "unbindKeepHostFiles",
                    "canRefresh": true
                },
                "workspaces": []
            }
        }),
        serde_json::json!({
            "response": "runtimeWorkspaceProvisioned",
            "value": { "kind": "approvalRequired", "detail": "Approve in Cage" }
        }),
        serde_json::json!({ "response": "removeRuntimeWorkspace" }),
        serde_json::json!({ "response": "refreshRuntimeWorkspace" }),
    ] {
        let response: Response = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), json);
    }
}

#[test]
fn cloudflare_provisioning_wire_payloads_round_trip() {
    for name in [
        "ProbeAgentRuntimeDraftWithCredential",
        "InspectCloudflareDeployEnvironment",
        "ListCloudflareSandboxes",
        "DeployCloudflareSandbox",
    ] {
        let command: Command = serde_json::from_value(request(name)).unwrap();
        assert!(!format!("{:?}", command.kind()).contains("synthetic-token"));
        match command {
            Command::ProbeAgentRuntimeDraftWithCredential { auth_token, .. }
            | Command::ListCloudflareSandboxes { auth_token, .. } => {
                let token = auth_token.unwrap();
                assert_eq!(token.bearer(), "synthetic-token");
                assert!(!format!("{token:?}").contains("synthetic-token"));
            }
            _ => {}
        }
    }

    for json in [
        serde_json::json!({"response":"cloudflareDeployEnvironment","value":{
            "wranglerAvailable":false,"wranglerVersion":null,"authenticated":false,
            "accountName":null,"accountId":null,"dockerAvailable":false,"dockerVersion":null,
            "templateAvailable":true,"detail":null
        }}),
        serde_json::json!({"response":"cloudflareSandboxes","value":[{
            "id":"isolated","state":"running","updatedAtUnixMs":123,"computeProfile":null,
            "backend":"containers"
        }]}),
        serde_json::json!({"response":"cloudflareSandboxDeployed","value":{
            "runtime":{"id":"runtime","name":"Runtime",
                "spec":{"kind":"cloudflareSandbox","endpointUrl":"https://example.test","sandboxId":"isolated"}},
            "endpointUrl":"https://example.test","workerName":"worker","sandboxId":"isolated",
            "instanceType":"basic","tokenSaved":true
        }}),
    ] {
        let response: Response = serde_json::from_value(json.clone()).unwrap();
        let encoded = serde_json::to_value(response).unwrap();
        assert_eq!(encoded["response"], json["response"]);
        assert!(serde_json::from_value::<Response>(encoded).is_ok());
    }
}

#[test]
fn runtime_command_redacts_environment_and_input_and_bounds_timeouts() {
    let command: Command = serde_json::from_value(request("RunRuntimeCommand")).unwrap();
    let Command::RunRuntimeCommand { request } = &command else {
        panic!("expected runtime command")
    };
    for private in ["secret-value", "secret-input"] {
        assert!(!format!("{command:?}").contains(private));
        assert!(!format!("{request:?}").contains(private));
    }
    assert_eq!(request.timeout().as_millis(), 60_000);
    for (input, expected) in [(0, 1), (300_001, 300_000)] {
        let mut request = request.clone();
        request.timeout_ms = Some(input);
        assert_eq!(request.timeout().as_millis(), expected);
    }
}

#[test]
fn workspace_replies_preserve_the_wire_format_and_redact_command_output() {
    let workspace = serde_json::json!({
        "id":"workspace","name":"Example","description":null,"defaultBranch":"main",
        "repositoryUrl":null,"projections":[],"createdAtUnixMs":1,"updatedAtUnixMs":1
    });
    for json in [
        serde_json::json!({"response":"workspaceCatalog","value":{"workspaces":[workspace],"runtimeDescriptors":[]}}),
        serde_json::json!({"response":"workspace","value":workspace}),
        serde_json::json!({"response":"workspaceProjection","value":{"kind":"approvalRequired","detail":"Approve in Cage"}}),
        serde_json::json!({"response":"runtimeCommand","value":{
            "runtimeId":"local","workspaceId":"workspace","resolvedCwd":"/project","exitCode":0,
            "stdout":"secret-value","stderr":"secret-input","truncated":false,"durationMs":7,"timedOut":false
        }}),
        serde_json::json!({"response":"ack"}),
    ] {
        let response: Response = serde_json::from_value(json.clone()).unwrap();
        if let Response::RuntimeCommand(result) = &response {
            assert!(!format!("{result:?}").contains("secret-"));
        }
        assert_eq!(serde_json::to_value(response).unwrap(), json);
    }
    let mut unknown = workspace;
    unknown["differentField"] = true.into();
    assert!(serde_json::from_value::<crate::LogicalWorkspace>(unknown).is_err());
}

#[test]
fn agent_file_replies_round_trip() {
    for json in [
        serde_json::json!({"response":"readTranscriptFile","value":{"type":"path","path":"/report.md"}}),
        serde_json::json!({"response":"completeAgentFiles","value":["report.md"]}),
    ] {
        let reply: Response = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(reply).unwrap(), json);
    }
}
