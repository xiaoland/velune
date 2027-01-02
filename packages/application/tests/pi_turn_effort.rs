#![cfg(unix)]

use axum::{Json, Router, http::header};
use serde_json::{Value, json};
use std::{
    net::TcpListener,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use velune_application::{
    ApplicationService, ClientViewId, Command, ComposedTurn, DeliveredSnapshot, Options, Response,
    RuntimeExecution, RuntimeHome, RuntimeTransport,
    config::{RuntimeComposerChoices, RuntimeInstance, TurnChoice},
    conversation::{RunState, RuntimeKind, TurnOutcome},
};
use velune_application_api::{
    AuthenticationEdit, ComposerContextKey, ComposerInputOperation, ComposerTargetRequest,
    ConversationOrganizationChange, ConversationReference, ConversationRenameEffect,
    DeletionEvidence, FirstTurn, FirstTurnOutcome, ModelSelection, NextTurn, ProviderDraft,
    SegmentEffect, TurnChoiceChange, change_next_turn, resolve_next_turn,
};
use velune_test_support::{TempRoot, wait_until};

const ID: &str = "pi";

fn execute(app: &ApplicationService, command: Command) -> Response {
    app.execute(ClientViewId("pi-effort-acceptance".into()), command)
        .unwrap_or_else(|failure| panic!("Pi acceptance command was rejected: {}", failure.code))
}

fn choice(app: &ApplicationService, id: Option<&str>) -> NextTurn {
    let Response::ReadRuntimeModels(models) = execute(
        app,
        Command::ReadRuntimeModels {
            runtime_id: ID.into(),
            conversation_id: id.map(str::to_owned),
            project: None,
            model_id: None,
            mode: Default::default(),
        },
    ) else {
        panic!("expected model catalog");
    };
    let Response::ReadComposerTargetBasis(basis) = execute(
        app,
        Command::ReadComposerTargetBasis {
            request: ComposerTargetRequest {
                runtime_id: ID.into(),
                conversation_id: id.map(str::to_owned),
            },
            choices: None,
        },
    ) else {
        panic!("expected composer basis");
    };
    let mut input = basis.input;
    input.catalog = Some(models);
    resolve_next_turn(input)
}

fn turn(text: &str, effort: Option<String>) -> ComposedTurn {
    ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        effort,
        permission_mode: None,
        attachments: vec![],
    }
}

fn finished(app: &ApplicationService, id: &str, count: usize) -> DeliveredSnapshot {
    let mut settled = None;
    assert!(
        wait_until(Duration::from_secs(15), || {
            let Ok(Response::ReadSnapshot(result)) = app.execute(
                ClientViewId("pi-effort-acceptance".into()),
                Command::ReadSnapshot {
                    runtime_id: ID.into(),
                    conversation_id: id.into(),
                },
            ) else {
                return false;
            };
            if let Some(snapshot) = result.snapshot
                && snapshot.run_state == RunState::Idle
                && snapshot.transcript_turns.len() == count
                && snapshot
                    .transcript_turns
                    .last()
                    .is_some_and(|turn| turn.outcome == Some(TurnOutcome::Completed))
            {
                settled = Some(snapshot);
                return true;
            }
            false
        }),
        "Pi did not complete the accepted turn"
    );
    settled.unwrap()
}

fn refresh(app: &ApplicationService, id: &str) -> DeliveredSnapshot {
    let Response::OpenConversation(result) = execute(
        app,
        Command::OpenConversation {
            runtime_id: ID.into(),
            conversation_id: id.into(),
        },
    ) else {
        panic!("expected history reload");
    };
    result.snapshot.unwrap()
}

fn effort(snapshot: &DeliveredSnapshot, index: usize) -> Option<&str> {
    snapshot.transcript_turns[index]
        .settings
        .as_ref()?
        .effort
        .as_deref()
}

fn node_probe(root: &TempRoot, node: &Path) -> PathBuf {
    symlink(node, root.join("real-node")).unwrap();
    root.write("observe-rpc.mjs", r#"
import { appendFileSync } from "node:fs";
if (process.argv[1]?.endsWith("/pi_rpc.mjs")) {
  const file = new URL("./effort-wire", import.meta.url);
  const push = process.stdin.push;
  let pending = "";
  let firstPrompt = false;
  process.once("exit", () => {
    if (firstPrompt) appendFileSync(new URL("./first-pi-closed", import.meta.url), "closed\n");
  });
  process.stdin.push = function (chunk, encoding) {
    if (chunk) {
      const lines = (pending + chunk.toString()).split("\n");
      pending = lines.pop();
      for (const line of lines) {
        try {
          const frame = JSON.parse(line);
          if (frame.type === "set_thinking_level" && ["off", "low", "medium", "high"].includes(frame.level))
            appendFileSync(file, frame.level + "\n");
          if (frame.type === "prompt" && /^effort-(first|second)$/.test(frame.message)) {
            firstPrompt ||= frame.message === "effort-first";
            appendFileSync(file, frame.message + "\n");
          }
        } catch {}
      }
    }
    return push.call(this, chunk, encoding);
  };
}
"#);
    root.executable("node", "#!/bin/sh\ndir=$(/usr/bin/dirname \"$0\")\nexec \"$dir/real-node\" --import \"$dir/observe-rpc.mjs\" \"$@\"\n")
}

type Upstream = (
    String,
    Arc<AtomicUsize>,
    Arc<tokio::sync::Notify>,
    tokio::sync::oneshot::Sender<()>,
    std::thread::JoinHandle<()>,
);

fn upstream() -> Upstream {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let first_reply = Arc::new(tokio::sync::Notify::new());
    let release = first_reply.clone();
    let (stop, done) = tokio::sync::oneshot::channel();
    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let router = Router::new().route("/v1/chat/completions", axum::routing::post(
                move |Json(body): Json<Value>| {
                    let count = count.clone();
                    let release = release.clone();
                    async move {
                        assert_eq!(body["stream"], true);
                        if count.fetch_add(1, Ordering::Relaxed) == 0 {
                            release.notified().await;
                        }
                        let chunk = |delta: Value, finish: Value| json!({
                            "id":"synthetic", "object":"chat.completion.chunk", "created":1,
                            "model":"effort-model", "choices":[{"index":0, "delta":delta, "finish_reason":finish}]
                        });
                        let reply = format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                            chunk(json!({"role":"assistant","content":"synthetic reply"}), Value::Null),
                            chunk(json!({}), json!("stop")));
                        ([(header::CONTENT_TYPE, "text/event-stream")], reply)
                    }
                }
            ));
            axum::serve(listener, router).with_graceful_shutdown(async { let _ = done.await; }).await.unwrap();
        });
    });
    (endpoint, calls, first_reply, stop, thread)
}

#[test]
#[ignore = "requires VELUNE_TEST_PI_BINARY and VELUNE_TEST_NODE_BINARY"]
fn real_pi_sdk_native_history_survives_a_cold_core_without_requests() {
    let root = TempRoot::new("pi-cold-effort");
    let workspace = root.dir("workspace");
    let agent = root.dir("agent");
    let source = velune_test_support::write_pi_three_turn_session(
        &agent,
        &workspace,
        "http://127.0.0.1:1/v1",
    );
    let input = std::fs::read_to_string(&source).unwrap();
    let header: Value = serde_json::from_str(input.lines().next().unwrap()).unwrap();
    let session_id = header["id"].as_str().unwrap();
    let mut output = String::new();
    let mut turns = [("high", "alpha"), ("low", "beta"), ("off", "gamma")].into_iter();
    for line in input.lines() {
        let mut entry: Value = serde_json::from_str(line).unwrap();
        if entry["message"]["role"] == "user" {
            let (effort, model) = turns.next().unwrap();
            let id = format!("effort-{effort}");
            let model_entry = json!({"type":"model_change","id":model,"parentId":entry["parentId"],
                "timestamp":entry["timestamp"],"provider":"synthetic","modelId":model});
            let change = json!({"type":"thinking_level_change","id":id,"parentId":model,
                "timestamp":entry["timestamp"],"thinkingLevel":effort});
            output.push_str(&format!("{model_entry}\n{change}\n"));
            entry["parentId"] = json!(id);
        }
        output.push_str(&format!("{entry}\n"));
    }
    std::fs::write(&source, output).unwrap();
    let options = Options {
        home_directory: root.dir("state"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources")
            .canonicalize()
            .unwrap(),
    };
    let app = ApplicationService::open(options.clone()).unwrap();
    let binary =
        |name| PathBuf::from(std::env::var_os(name).expect("explicit test binary required"));
    execute(&app, Command::UpsertRuntimeWithExecution {
        runtime: RuntimeInstance {
            enabled: true, id: ID.into(), name: "Real Pi SDK".into(), type_id: RuntimeKind::Pi,
            gateway_id: "default".into(),
            settings: serde_json::from_value(json!({
                "binary":binary("VELUNE_TEST_PI_BINARY"), "nodeBinary":binary("VELUNE_TEST_NODE_BINARY"),
                "agentDir":agent, "sessionDir":agent.join("sessions")
            })).unwrap(),
        },
        execution: RuntimeExecution {
            transport: RuntimeTransport::Local, home: RuntimeHome::Existing { path: root.dir("os-home").display().to_string() },
            remote_resources_directory: None,
        },
    });
    let resolve = |app: &ApplicationService| {
        let Response::ResolveAgentUri(result) = execute(
            app,
            Command::ResolveAgentUri {
                uri: format!("agents://pi/{session_id}"),
                runtime_id: Some(ID.into()),
            },
        ) else {
            panic!("expected Pi address resolution");
        };
        assert!(result.failures.is_empty());
        result.conversations
    };
    let initial = resolve(&app);
    assert_eq!(initial.len(), 1);
    let id = initial[0].conversation.id.clone();
    let before = refresh(&app, &id);
    execute(
        &app,
        Command::OrganizeConversations {
            conversations: vec![ConversationReference {
                runtime_id: ID.into(),
                conversation_id: id.clone(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            change: ConversationOrganizationChange::Pin,
        },
    );
    app.close(false).unwrap();
    let moved = source.with_file_name("relocated.jsonl");
    std::fs::rename(&source, &moved).unwrap();
    let app = ApplicationService::open(options.clone()).unwrap();
    let relocated = resolve(&app);
    assert_eq!(relocated.len(), 1);
    assert_eq!(relocated[0].conversation.id, id);
    assert!(relocated[0].pinned);
    let after = refresh(&app, &id);
    let efforts = |snapshot: &DeliveredSnapshot| {
        (0..3)
            .map(|index| effort(snapshot, index).map(str::to_owned))
            .collect::<Vec<_>>()
    };
    eprintln!(
        "E4 CLI before={:?}, cold={:?}",
        efforts(&before),
        efforts(&after)
    );
    assert!(!root.exists("state/turn-requests.json"));
    assert_eq!(
        efforts(&after),
        ["high", "low", "off"].map(|level| Some(level.into()))
    );
    assert_eq!(efforts(&before), efforts(&after));
    for (turn, expected_model) in after
        .transcript_turns
        .iter()
        .zip(["alpha", "beta", "gamma"])
    {
        let settings = turn.settings.as_ref().unwrap();
        assert_eq!(settings.model.as_deref(), Some(expected_model));
        assert_eq!(
            settings.model_selection,
            Some(ModelSelection::Native {
                provider_id: Some("synthetic".into()),
                model_id: expected_model.into(),
            })
        );
    }
    app.close(false).unwrap();
    std::fs::copy(&moved, &source).unwrap();
    let app = ApplicationService::open(options).unwrap();
    let failure = app
        .execute(
            ClientViewId("pi-conflict".into()),
            Command::OpenConversation {
                runtime_id: ID.into(),
                conversation_id: id.clone(),
            },
        )
        .err()
        .expect("duplicate Pi SDK session ID must be rejected");
    assert_eq!(failure.class(), velune_application_api::FailureClass::Stale);
    for value in [
        &id,
        &source.display().to_string(),
        &moved.display().to_string(),
    ] {
        assert!(failure.message.contains(value.as_str()));
    }
    let Response::ReadComposerOwner(owner_id) = execute(&app, Command::ReadComposerOwner) else {
        panic!("expected composer owner");
    };
    let draft = ComposerContextKey::Conversation {
        owner_id,
        conversation_id: id.clone(),
    };
    execute(
        &app,
        Command::ManageComposerInputs {
            operation: ComposerInputOperation::Ensure {
                context: draft.clone(),
                input_id: "10000000-0000-4000-8000-000000000000".into(),
                seed: Default::default(),
            },
        },
    );
    let has_draft = || {
        let Response::ManageComposerInputs(update) = execute(
            &app,
            Command::ManageComposerInputs {
                operation: ComposerInputOperation::Read {
                    since_revision: None,
                },
            },
        ) else {
            panic!("expected composer inputs")
        };
        update
            .state
            .unwrap()
            .bindings
            .iter()
            .any(|binding| binding.context == draft)
    };
    let delete = || {
        let Response::DeleteConversation(receipt) = execute(
            &app,
            Command::DeleteConversation {
                runtime_id: ID.into(),
                conversation_id: id.clone(),
            },
        ) else {
            panic!("expected a Pi deletion receipt");
        };
        assert_eq!(receipt.segments.len(), 1);
        assert_eq!(receipt.segments[0].conversation_id, id);
        assert!(receipt.cleanup_failures.is_empty());
        receipt.segments.into_iter().next().unwrap().status
    };
    let SegmentEffect::Rejected { failure } = delete() else {
        panic!("deleting an ambiguous Pi reference must be rejected");
    };
    assert_eq!(failure.code, "pi_session_ambiguous");
    assert!(has_draft());
    assert!(source.is_file() && moved.is_file());
    let locations = resolve(&app);
    assert_eq!(locations.len(), 2);
    assert!(
        locations
            .iter()
            .all(|candidate| candidate.conversation.id != id)
    );
    for candidate in locations {
        assert_eq!(
            refresh(&app, &candidate.conversation.id).messages.len(),
            before.messages.len()
        );
    }
    std::fs::remove_file(&source).unwrap();
    assert_eq!(refresh(&app, &id).messages.len(), before.messages.len());
    let title = "Renamed after relocation";
    let Response::RenameConversation(receipt) = execute(
        &app,
        Command::RenameConversation {
            runtime_id: ID.into(),
            conversation_id: id.clone(),
            title: title.into(),
        },
    ) else {
        panic!("expected a Pi rename receipt");
    };
    assert!(matches!(receipt.effect, ConversationRenameEffect::Applied));
    assert_eq!(refresh(&app, &id).conversation.title.display_text(), title);
    assert!(matches!(
        delete(),
        SegmentEffect::Deleted {
            evidence: DeletionEvidence::NativeApplied
        }
    ));
    assert!(!moved.exists());
    assert!(!has_draft());
    assert!(matches!(
        delete(),
        SegmentEffect::Deleted {
            evidence: DeletionEvidence::ConfirmedAbsent
        }
    ));
    app.close(false).unwrap();
}

#[test]
#[ignore = "requires VELUNE_TEST_PI_BINARY and VELUNE_TEST_NODE_BINARY"]
fn real_pi_sdk_managed_effort_survives_reload_and_drives_next_send() {
    let binary =
        |name| PathBuf::from(std::env::var_os(name).expect("explicit test binary required"));
    let root = TempRoot::new("pi-turn-effort");
    let options = Options {
        home_directory: root.dir("state"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources")
            .canonicalize()
            .unwrap(),
    };
    let (endpoint, calls, first_reply, stop, server) = upstream();
    let node = node_probe(&root, &binary("VELUNE_TEST_NODE_BINARY"));
    let mut app = ApplicationService::open(options.clone()).unwrap();
    let provider: ProviderDraft = serde_json::from_value(json!({
        "id":"synthetic", "name":"Loopback", "protocol":"chatCompletionsV1", "endpoint":endpoint,
        "executionBackend":"http", "requestProfile":"native", "authenticationSource":"apiKey", "quotaSource":"none",
        "models":[{"recordKey":"effort-model","providerModelId":"effort-model","nickname":"Effort Model",
            "contextWindow":32000,"maxOutputTokens":1024,"reasoningLevels":["low","medium","high"]}],
        "quotaLimits":[]
    })).unwrap();
    execute(
        &app,
        Command::SaveProvider {
            gateway_id: "default".into(),
            provider,
            authentication_edit: AuthenticationEdit::SetApiKey {
                value: "fake-local-test".into(),
            },
            quota_authentication_edit: None,
        },
    );
    let agent = root.dir("agent");
    let sessions = root.dir("sessions");
    execute(&app, Command::UpsertRuntimeWithExecution {
        runtime: RuntimeInstance {
            enabled: true, id: ID.into(), name: "Real Pi SDK".into(), type_id: RuntimeKind::Pi,
            gateway_id: "default".into(),
            settings: serde_json::from_value(json!({
                "binary":binary("VELUNE_TEST_PI_BINARY"), "nodeBinary":node, "agentDir":agent, "sessionDir":sessions
            })).unwrap(),
        },
        execution: RuntimeExecution {
            transport: RuntimeTransport::Local, home: RuntimeHome::Existing { path: root.dir("os-home").display().to_string() },
            remote_resources_directory: None,
        },
    });
    let model = ModelSelection::Managed {
        model_record_key: "effort-model".into(),
    };
    execute(
        &app,
        Command::SetRuntimeComposerChoices {
            choices: RuntimeComposerChoices {
                runtime_id: ID.into(),
                runtime_type: RuntimeKind::Pi,
                last_chosen: TurnChoice {
                    model: Some(model.clone()),
                    ..Default::default()
                },
            },
        },
    );
    let initial = choice(&app, None);
    assert_eq!(initial.model.as_ref(), Some(&model));
    let previous = Some(RuntimeComposerChoices {
        runtime_id: ID.into(),
        runtime_type: RuntimeKind::Pi,
        last_chosen: TurnChoice {
            model: Some(model.clone()),
            ..Default::default()
        },
    });
    let chosen = change_next_turn(
        initial,
        previous,
        TurnChoiceChange::Effort {
            level: Some("high".into()),
        },
    )
    .expect("test model offers high");
    execute(
        &app,
        Command::SetRuntimeComposerChoices {
            choices: chosen.runtime_choices.unwrap(),
        },
    );
    let first = choice(&app, None);
    assert_eq!(first.effective_effort.as_deref(), Some("high"));
    let Response::CreateConversationWithTurn(created) = execute(
        &app,
        Command::CreateConversationWithTurn {
            runtime_id: ID.into(),
            cwd: Some(root.dir("workspace").display().to_string()),
            temporary: false,
            project: None,
            selection: Some(model.clone()),
            first_turn: FirstTurn {
                submission_id: None,
                target_runtime_id: ID.into(),
                turn: turn("effort-first", first.effective_effort),
                composer: None,
            },
        },
    ) else {
        panic!("expected created conversation");
    };
    assert!(
        matches!(created.turn, FirstTurnOutcome::Sent { .. }),
        "first turn was not accepted"
    );
    let id = created.created.snapshot.unwrap().conversation.id;
    first_reply.notify_one();
    // Exercise managed cleanup with no client projection queries between acceptance
    // and process exit. The next observation must actually reload the durable session.
    assert!(
        root.wait_for("first-pi-closed", Duration::from_secs(15)),
        "Pi process did not close after settling"
    );
    let settled = finished(&app, &id, 1);
    assert!(
        wait_until(Duration::from_secs(10), || app.close(false).is_ok()),
        "core failed to close after the first accepted turn settled"
    );
    let mut files = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
    let original = files.next().expect("Pi wrote the first session");
    assert!(files.next().is_none());
    let moved = sessions.join("moved-managed-session.jsonl");
    std::fs::rename(&original, &moved).unwrap();
    app = ApplicationService::open(options.clone()).unwrap();
    let mut reloaded = None;
    assert!(
        wait_until(Duration::from_secs(10), || {
            let snapshot = refresh(&app, &id);
            if snapshot
                .transcript_turns
                .first()
                .is_some_and(|turn| turn.user_message_id.starts_with("pi:"))
            {
                reloaded = Some(snapshot);
            }
            reloaded.is_some()
        }),
        "reloaded history must have the Pi entry identity"
    );
    let reloaded = reloaded.unwrap();
    let next = choice(&app, Some(&id));
    eprintln!(
        "E2 settled={:?}, reloaded={:?}, composer={:?}",
        effort(&settled, 0),
        effort(&reloaded, 0),
        next.effective_effort
    );
    execute(
        &app,
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: ID.into(),
            conversation_id: id.clone(),
            target_runtime_id: ID.into(),
            selection: next.model,
            turn: turn("effort-second", None),
        },
    );
    finished(&app, &id, 2);
    assert!(!original.exists());
    assert!(
        std::fs::read_to_string(&moved)
            .unwrap()
            .contains("effort-second")
    );
    let wire = root.read("effort-wire");
    let wire: Vec<_> = wire.lines().collect();
    eprintln!("E3 Pi wire={wire:?}");
    assert_eq!(
        calls.load(Ordering::Relaxed),
        2,
        "both turns reached the isolated model"
    );
    let close = |app: &ApplicationService| {
        assert!(
            wait_until(Duration::from_secs(10), || app.close(true).is_ok()),
            "core failed to close"
        )
    };
    close(&app);
    app = ApplicationService::open(options).unwrap();
    let cold = refresh(&app, &id);
    let cold_next = choice(&app, Some(&id));
    eprintln!(
        "E4 cold turns={:?}, composer={:?}",
        [effort(&cold, 0), effort(&cold, 1)],
        cold_next.effective_effort
    );
    close(&app);
    stop.send(()).unwrap();
    server.join().unwrap();

    assert_eq!(
        (
            effort(&reloaded, 0),
            next.effective_effort.as_deref(),
            wire.as_slice(),
            effort(&cold, 0),
            effort(&cold, 1),
            cold_next.effective_effort.as_deref()
        ),
        (
            Some("high"),
            Some("high"),
            &["high", "effort-first", "high", "effort-second"][..],
            Some("high"),
            Some("high"),
            Some("high")
        ),
        "E2–E4: native turn settings and the next prompt must retain high"
    );
    assert_eq!(
        reloaded.transcript_turns[0]
            .settings
            .as_ref()
            .unwrap()
            .model_selection
            .as_ref(),
        Some(&model)
    );
}
