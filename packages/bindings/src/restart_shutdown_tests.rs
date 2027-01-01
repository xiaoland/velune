use super::*;
use std::{collections::BTreeMap, time::Duration};
use velune_test_support::{TempRoot, wait_until};

const CONVERSATION_TITLE: &str = "original turn";

struct Fixture {
    root: TempRoot,
    app: Arc<VeluneApplication>,
    conversation_id: String,
}

impl Fixture {
    fn running() -> Self {
        let root = TempRoot::new("binding-restart-shutdown");
        let codex = root.executable(
            "codex",
            include_str!("../../application/src/local/restart_resume/fixture.py"),
        );
        let home = root.dir("home");
        let agent = root.dir("codex-agent");
        let app = Self::open(&root);
        app.upsert_runtime_with_execution(
            RuntimeInstance {
                id: "codex".into(),
                enabled: true,
                name: "Synthetic Codex".into(),
                type_id: RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), codex.to_string_lossy().into_owned()),
                    ("agentDir".into(), agent.to_string_lossy().into_owned()),
                    ("nodeBinary".into(), "/bin/sh".into()),
                ]),
            },
            RuntimeExecution {
                home: RuntimeHome::Existing {
                    path: home.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        )
        .unwrap();
        let conversation_id = app
            .create_conversation(
                "codex".into(),
                Some(root.to_string_lossy().into_owned()),
                None,
            )
            .unwrap()
            .snapshot
            .unwrap()
            .conversation
            .id;
        let composed = |text: &str, attachments| ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: None,
            permission_mode: None,
            attachments,
        };
        app.send_turn(
            "codex".into(),
            conversation_id.clone(),
            "codex".into(),
            None,
            composed(CONVERSATION_TITLE, Vec::new()),
            None,
        )
        .unwrap();
        assert!(wait_until(Duration::from_secs(8), || {
            app.shutdown_impact().unwrap().resumable_stopping_work_count == 1
        }));
        let attachment = root.write("note.txt", "synthetic attachment");
        app.send_queue(
            "codex".into(),
            conversation_id.clone(),
            SendQueueOperation::Add {
                source_runtime_id: "codex".into(),
                target_runtime_id: "codex".into(),
                selection: None,
                turn: composed(
                    "with attachment",
                    vec![attachment.to_string_lossy().into_owned()],
                ),
            },
            None,
        )
        .unwrap();
        Self {
            root,
            app,
            conversation_id,
        }
    }

    fn open(root: &TempRoot) -> Arc<VeluneApplication> {
        VeluneApplication::open(BindingOptions {
            home_directory: root.join("app").to_string_lossy().into_owned(),
            resources_directory: root.to_string_lossy().into_owned(),
        })
        .unwrap()
    }

    fn assert_running(&self) {
        assert_eq!(
            ShutdownImpact {
                affected_work: Vec::new(),
                ..self.app.shutdown_impact().unwrap()
            },
            ShutdownImpact {
                stopping_work_count: 1,
                resumable_stopping_work_count: 1,
                non_restorable_stopping_queued_message_count: 1,
                stopping_queued_message_count: 1,
                ..Default::default()
            }
        );
        assert!(!self.root.exists("app/restart-resume-turns.json"));
    }
}

#[test]
fn restart_shutdown_saves_owner_work_after_releasing_a_derived_view() {
    let fixture = Fixture::running();
    fixture.assert_running();
    let BindingError::Diagnostic {
        detail,
        operation_id,
        failure_class,
        ..
    } = fixture.app.shutdown().unwrap_err();
    assert_eq!(failure_class, FailureClass::Busy);
    assert!(detail.contains(CONVERSATION_TITLE), "{detail}");
    assert!(!detail.contains(&fixture.conversation_id), "{detail}");
    let telemetry = &fixture.app.diagnostics.telemetry;
    assert!(telemetry.flush());
    let problem = telemetry
        .problems("test")
        .unwrap()
        .into_iter()
        .find(|problem| problem.operation_id.as_ref() == Some(&operation_id))
        .unwrap();
    assert_eq!(problem.detail, detail);
    assert_eq!(
        problem.shutdown_work_ids,
        std::slice::from_ref(&fixture.conversation_id)
    );

    let view = fixture.app.with_client_view("window".into()).unwrap();
    view.snapshot("codex".into(), fixture.conversation_id.clone())
        .unwrap();
    assert_eq!(view.shutdown_impact().unwrap(), ShutdownImpact::default());
    view.shutdown_stopping_work_for_restart().unwrap();
    assert!(matches!(
        view.shutdown_impact(),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Closed,
            ..
        })
    ));
    fixture.assert_running();

    fixture.app.shutdown_stopping_work_for_restart().unwrap();
    assert!(matches!(
        fixture.app.shutdown_impact(),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Closed,
            ..
        })
    ));
    let ledger: serde_json::Value =
        serde_json::from_str(&fixture.root.read("app/restart-resume-turns.json")).unwrap();
    assert_eq!(ledger["schemaVersion"], 2);
    assert_eq!(ledger["turns"].as_array().unwrap().len(), 1);
    assert_eq!(
        ledger["turns"][0]["nativeConversationId"],
        fixture.conversation_id
    );
    assert_eq!(ledger["turns"][0]["queue"], serde_json::json!([]));
    assert!(
        fixture
            .root
            .read("codex-wire")
            .contains("\"kind\": \"interrupt\"")
    );
}

#[cfg(feature = "remote")]
#[test]
fn restart_shutdown_on_a_paired_proxy_keeps_the_execution_host_running() {
    use velune_remote::{DiscoveryConfig, PathPolicy, RelayConfig};
    let fixture = Fixture::running();
    let options = |name: &str| BindingRemoteOptions {
        identity_file: fixture
            .root
            .join(format!("{name}-identity"))
            .to_string_lossy()
            .into_owned(),
        state_file: fixture
            .root
            .join(format!("{name}-state.json"))
            .to_string_lossy()
            .into_owned(),
        device_name: name.into(),
        relay: RelayConfig::default(),
        discovery: DiscoveryConfig::None,
        path_policy: PathPolicy::Automatic,
        bind_addresses: vec!["127.0.0.1:0".into()],
        request_timeout_ms: 10_000,
    };
    let host = VeluneRemoteEndpoint::open(options("host"), Some(fixture.app.clone())).unwrap();
    let client = VeluneRemoteEndpoint::open(options("client"), None).unwrap();
    let invitation = host.create_invitation(60).unwrap();
    let pending = client.begin_pairing(invitation.encoded).unwrap();
    host.approve_pairing(pending.attempt_id, client.descriptor().unwrap().endpoint_id)
        .unwrap();
    let peer = host.descriptor().unwrap().endpoint_id;
    client.pairing_status(peer.clone()).unwrap();
    let proxy = client.connect(peer, "remote-window".into()).unwrap();

    assert_eq!(proxy.shutdown_impact().unwrap(), ShutdownImpact::default());
    proxy.shutdown_stopping_work_for_restart().unwrap();
    assert!(matches!(
        proxy.shutdown_impact(),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Closed,
            ..
        })
    ));
    fixture.assert_running();
    client.shutdown().unwrap();
    host.shutdown().unwrap();
    fixture.app.shutdown_stopping_work().unwrap();
    assert!(!fixture.root.exists("app/restart-resume-turns.json"));
}
