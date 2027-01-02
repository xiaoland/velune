use super::*;
use std::collections::BTreeSet;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use velune_test_support::TempRoot;

mod acp;
mod active_index;
mod automation;
mod claude_edit;
mod claude_queue;
mod codex_acknowledgements;
mod codex_control;
mod codex_drafts;
mod codex_queue;
mod codex_steering;
mod codex_submission;
mod collaboration;
mod control;
mod creation;
mod first_turn;
mod git_library;
mod hook_library;
mod mcp_telemetry;
mod naming;
mod native_composer_drafts;
mod receipts;
mod resources;
mod resources_mcp;
mod responsiveness;
mod tracked_submission;
mod window_requests;

struct Fixture(TempRoot);
impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("control-gate");
        root.executable(
            "claude",
            include_str!("execution_tests/fixtures/claude_control.py"),
        );
        Self(root)
    }
    fn codex() -> Self {
        let root = TempRoot::new("bootstrap-gate");
        root.executable("codex", include_str!("execution_tests/fixtures/codex.py"));
        Self(root)
    }

    fn codex_list_index() -> Self {
        let root = TempRoot::new("codex-list");
        root.dir("native/sessions/2026/11/23");
        root.executable(
            "codex",
            include_str!("execution_tests/fixtures/codex_index.py"),
        );
        Self(root)
    }

    fn claude_naming() -> Self {
        let root = TempRoot::new("claude-naming");
        root.executable(
            "claude",
            include_str!("execution_tests/fixtures/claude_naming.py"),
        );
        Self(root)
    }

    fn wait(&self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.0.join(name).exists() {
            assert!(
                Instant::now() < deadline,
                "synthetic helper did not enter {name}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for attempt in 1..=2 {
            let _ = fs::write(self.0.join(format!("release-{attempt}")), []);
        }
    }
}

fn request_later(
    service: &ApplicationService,
    view: &str,
    command: Command,
) -> mpsc::Receiver<Result<Response, Failure>> {
    let (reply, result) = mpsc::channel();
    let service = service.clone();
    let view = ClientViewId(view.into());
    std::thread::spawn(move || {
        let _ = reply.send(service.execute(view, command));
    });
    result
}

fn assert_read_before_release(service: &ApplicationService) {
    let result = request_later(
        service,
        "other-view",
        Command::ReadRuntimeHomeDirectory {
            runtime_id: "synthetic".into(),
        },
    );
    assert!(matches!(
        result
            .recv_timeout(Duration::from_secs(30))
            .unwrap()
            .unwrap(),
        Response::ReadRuntimeHomeDirectory(_)
    ));
}

impl Fixture {
    fn codex_control(mode: &str) -> Self {
        let fixture = Self::codex();
        fs::write(fixture.0.join("mode"), mode).unwrap();
        fs::write(
            fixture.0.join("codex"),
            include_str!("execution_tests/fixtures/codex_control.py"),
        )
        .unwrap();
        fixture
    }

    fn wire(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.0.join("wire"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn native_selection() -> Option<crate::ModelSelection> {
    Some(crate::ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "synthetic-native".into(),
    })
}

fn control_turn(text: &str) -> crate::ComposedTurn {
    crate::ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        effort: None,
        permission_mode: None,
        attachments: vec![],
    }
}

fn codex_control_runtime(fixture: &Fixture, runtime_id: &str) -> crate::config::RuntimeInstance {
    crate::config::RuntimeInstance {
        enabled: true,
        id: runtime_id.into(),
        name: "Synthetic Codex".into(),
        type_id: crate::conversation::RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            (
                "binary".into(),
                fixture.0.join("codex").to_string_lossy().into_owned(),
            ),
            ("nodeBinary".into(), "/synthetic/not-executed-node".into()),
            (
                "agentDir".into(),
                fixture.0.join("native").to_string_lossy().into_owned(),
            ),
        ]),
    }
}

fn created_codex(
    app: &ApplicationService,
    fixture: &Fixture,
    runtime_id: &str,
    selection: Option<crate::ModelSelection>,
) -> String {
    app.execute(
        ClientViewId("control-view".into()),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(fixture, runtime_id),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let Response::CreateConversation(created) = app
        .execute(
            ClientViewId("control-view".into()),
            Command::CreateConversation {
                runtime_id: runtime_id.into(),
                cwd: Some(fixture.0.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection,
            },
        )
        .unwrap()
    else {
        panic!("creation response")
    };
    created.snapshot.unwrap().conversation.id
}

fn running_codex(app: &ApplicationService, fixture: &Fixture, runtime_id: &str) -> String {
    let id = created_codex(app, fixture, runtime_id, native_selection());
    app.execute(
        ClientViewId("control-view".into()),
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: runtime_id.into(),
            conversation_id: id.clone(),
            target_runtime_id: runtime_id.into(),
            selection: native_selection(),
            turn: control_turn("synthetic input"),
        },
    )
    .unwrap();
    id
}

fn control_snapshot(app: &ApplicationService, id: &str) -> crate::DeliveredSnapshot {
    runtime_control_snapshot(app, "synthetic", id)
}

fn runtime_control_snapshot(
    app: &ApplicationService,
    runtime_id: &str,
    id: &str,
) -> crate::DeliveredSnapshot {
    let response = request_later(
        app,
        "observer",
        Command::ReadSnapshot {
            runtime_id: runtime_id.into(),
            conversation_id: id.into(),
        },
    )
    .recv_timeout(Duration::from_secs(30))
    .unwrap()
    .unwrap();
    let Response::ReadSnapshot(result) = response else {
        panic!("snapshot response")
    };
    result.snapshot.unwrap()
}

fn open_control_service(fixture: &Fixture) -> ApplicationService {
    ApplicationService::open(Options {
        home_directory: fixture.0.join("app"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap()
}

fn mcp_codex_fixture(label: &str) -> Fixture {
    let fixture = Fixture(TempRoot::new(label));
    let binary = fixture.0.join("codex");
    fs::write(&binary, velune_test_support::CODEX_MCP_SCRIPT).unwrap();
    fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
    fixture
}

fn next_codex_send(id: &str) -> Command {
    Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: id.into(),
        target_runtime_id: "synthetic".into(),
        selection: native_selection(),
        turn: control_turn("one typed input"),
    }
}

fn provider_wire_reads(fixture: &Fixture) -> usize {
    fixture
        .wire()
        .iter()
        .filter(|record| {
            matches!(
                record["method"].as_str(),
                Some("initialize" | "config/read" | "thread/read" | "thread/resume")
            )
        })
        .count()
}

fn reply_before_submission_ack(app: &ApplicationService, fixture: &Fixture, id: &str) {
    assert_read_before_release(app);
    let deadline = Instant::now() + Duration::from_secs(2);
    let interaction = loop {
        let snapshot = control_snapshot(app, id);
        if let Some(interaction) = snapshot.pending_interactions.first() {
            assert!(snapshot.messages.iter().any(|message| message.blocks.iter().any(|block|
                matches!(block, crate::DeliveredBlock::Text { text } if text.contains("before send ACK") || text.contains("before steer ACK")))));
            break interaction.id.clone();
        }
        assert!(Instant::now() < deadline);
    };
    assert!(matches!(
        request_later(
            app,
            "replier",
            Command::ReplyRuntimeInteraction {
                runtime_id: "synthetic".into(),
                conversation_id: id.into(),
                interaction_id: interaction,
                reply: crate::conversation::RuntimeInteractionReply::Decision {
                    option_id: "accept".into()
                },
            }
        )
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap(),
        Response::ReplyRuntimeInteraction(_)
    ));
    fixture.wait("reply-written");
}

fn assert_unaccepted_queue_head(snapshot: &crate::DeliveredSnapshot, text: &str) {
    use crate::conversation::QueuePause;
    assert_eq!(snapshot.follow_up.paused, Some(QueuePause::SendFailed));
    let [head] = snapshot.follow_up.queue.as_slice() else {
        panic!("expected the original unaccepted queue head");
    };
    assert_eq!(head.text, text);
    assert!(
        head.operation_id.is_some() && head.edit_context.is_some(),
        "{head:?}"
    );
}
