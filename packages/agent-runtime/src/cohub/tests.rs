use super::*;
use crate::{
    LiveConversation, TurnInput,
    conversation::{MessageBlock, MessageRole, RunState, ToolState},
    execution::ExecutionTarget,
    projects::NativeProjectKind,
    version::{RuntimeKind, check_version, variant},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use velune_conversation::ConversationInitiator::{Automation, Human};
use velune_conversation::authentication::AuthenticationEvent;
use velune_test_support::TempRoot;

#[path = "../../../test-support/fixtures/cohub/loopback.rs"]
mod loopback;
use loopback::{node_binary, stage_synthetic_cohub_sdk, start_mock_server};

fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources")
}
#[test]
fn cohub_reports_its_locked_sdk_without_probing_external_files() {
    let descriptor = variant(RuntimeKind::Cohub);
    let lock: serde_json::Value =
        serde_json::from_str(include_str!("../../runtime-support/package-lock.json")).unwrap();
    let version = lock["packages"]["node_modules/@neta-art/cohub"]["version"]
        .as_str()
        .unwrap();
    assert_eq!(descriptor.versions.describe(), format!("SDK {version}"));
    assert!(descriptor.executable().is_none());
    assert_eq!(
        check_version(RuntimeKind::Cohub, Path::new("/unused/cohub"), None).unwrap(),
        version
    );
}

#[test]
fn cohub_auth_history_and_live_session_work_against_loopback_server() {
    let node = node_binary();
    let major: u32 = String::from_utf8_lossy(
        &velune_process::command(&node)
            .arg("-p")
            .arg("process.versions.node.split('.')[0]")
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .parse()
    .unwrap();
    assert!(major >= 24, "test requires Node 24+, got {major}");

    let server = start_mock_server(&node);
    server.testing("seed-public-api-session");
    let dir = TempRoot::new("cohub-e2e");
    stage_synthetic_cohub_sdk(dir.path(), &resources_dir());
    let config_dir = dir.path().join("isolated-config");
    fs::create_dir_all(&config_dir).unwrap();

    let cfg = CohubConfig {
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        node_binary: node,
        config_dir: Some(config_dir.clone()),
        resources_directory: dir.path().to_owned(),
        endpoint: CohubEndpointConfig {
            api_base_url: Some(server.base_url.clone()),
            ws_url: Some(server.ws_url.clone()),
            auth_issuer: Some(server.base_url.clone()),
            auth_client_id: Some("test-client".into()),
            auth_resource: Some("https://api.talesofai".into()),
            auth_scope: Some("openid offline_access".into()),
        },
    };

    let initial = auth::inspect(&cfg).unwrap();
    assert!(!initial.configured);
    assert_eq!(initial.endpoint, server.base_url);

    let mut login = auth::CohubLogin::start(&cfg).unwrap();
    let mut saw_code = false;
    let mut finished_ok = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let progress = login.poll().unwrap();
        for ev in progress.events {
            match ev {
                AuthenticationEvent::Notified { notification }
                    if notification.kind == "device_code" =>
                {
                    assert_eq!(notification.user_code.as_deref(), Some("ABCD-EFGH"));
                    assert_eq!(notification.poll_interval_seconds, Some(1));
                    assert!(notification.expires_at_unix_ms.is_some());
                    saw_code = true;
                }
                AuthenticationEvent::Finished { ok: true, .. } => {
                    finished_ok = true;
                }
                AuthenticationEvent::Finished {
                    ok: false, error, ..
                } => {
                    panic!("login failed: {error:?}");
                }
                _ => {}
            }
        }
        if finished_ok {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_code && finished_ok);

    let signed_in = auth::inspect(&cfg).unwrap();
    assert!(signed_in.configured);
    assert_eq!(signed_in.account_label.as_deref(), Some("Tester (@tester)"));
    assert_eq!(signed_in.username.as_deref(), Some("tester"));

    check_history_and_fork(&cfg);
    let mut live = CohubSession::open(
        &cfg,
        "cohub-inst",
        CohubOpen::Resume {
            space_id: Some("space-home"),
            native_id: "space-home/sess-1",
            model: Some("cohub::anthropic::claude-sonnet-4".into()),
            seed: None,
        },
    )
    .unwrap();
    assert!(live.survives_host_exit());
    assert_eq!(live.snapshot().unwrap().run_state, RunState::Idle);
    live.begin_prompt(
        CohubPromptKind::Direct,
        CohubPromptSource::Human,
        &TurnInput {
            text: "Follow up".into(),
            effort: Some("high".into()),
            permission_mode: None,
            images: Vec::new(),
        },
        &[],
        None,
    )
    .unwrap();
    let follow_up = prompt_result(&mut live).unwrap();
    assert_eq!(
        server.testing("state")["turns"][follow_up]["meta"]["source"],
        "desktop"
    );
    assert_eq!(
        live.snapshot().unwrap().conversation.initiator,
        Some(Automation)
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        live.poll().unwrap();
        if live.snapshot().unwrap().messages.iter().any(|message| {
            message.blocks.iter().any(
                |block| matches!(block, MessageBlock::Text { text } if text == "Echo: Follow up"),
            )
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "settled prompt absent from live history"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(live.snapshot().unwrap().run_state, RunState::Idle);
    let executions = &live.snapshot().unwrap().executions;
    let activity = executions
        .current
        .as_ref()
        .expect("settled owned Cohub turn");
    assert!(activity.ended);
    assert_eq!(
        executions
            .records
            .iter()
            .find(|record| record.id == activity.execution_id)
            .unwrap()
            .outcome,
        Some(crate::conversation::TurnOutcome::Completed)
    );
    live.cancel().unwrap();
    live.detach().unwrap();

    server.testing("external");

    let read = || history::read_session(&cfg, "cohub-inst", "space-home/sess-1").unwrap();
    let running = read();
    assert_eq!(running.run_state, RunState::Running);
    assert_eq!(running.queued_messages[0].id, "cohub-queued:web-queue");
    assert!(!running.queued_messages[0].pending_steer);
    assert_eq!(
        running.history.messages.last().unwrap().id,
        "cohub-user:external"
    );
    let mut live = CohubSession::open(
        &cfg,
        "cohub-inst",
        CohubOpen::Resume {
            space_id: None,
            native_id: "space-home/sess-1",
            model: None,
            seed: None,
        },
    )
    .unwrap();
    assert!(live.can_steer() && live.snapshot().unwrap().actions.can_cancel);
    live.begin_prompt(
        CohubPromptKind::Queue { model: None },
        CohubPromptSource::Human,
        &TurnInput {
            text: "From Velune".into(),
            effort: Some("high".into()),
            permission_mode: None,
            images: Vec::new(),
        },
        &[],
        Some("test-submission"),
    )
    .unwrap();
    let queued_id = format!("cohub-queued:{}", prompt_result(&mut live).unwrap());
    let queue = &live.snapshot().unwrap().follow_up.queue;
    assert_eq!(queue[1].id, queued_id);
    assert_eq!(queue[1].submission_id.as_deref(), Some("test-submission"));
    assert!(!queue[1].pending_steer);
    live.steer_queued_turn("web-queue").unwrap();
    live.begin_prompt(
        CohubPromptKind::Steer,
        CohubPromptSource::Human,
        &TurnInput {
            text: "Steer from Velune".into(),
            effort: None,
            permission_mode: None,
            images: Vec::new(),
        },
        &[],
        Some("steer-submission"),
    )
    .unwrap();
    let steer_id = format!("cohub-queued:{}", prompt_result(&mut live).unwrap());
    assert_eq!(steer_id, "cohub-queued:turn-6");
    let live_queue = &live.snapshot().unwrap().follow_up.queue;
    assert!(live_queue[0].pending_steer);
    assert_eq!(live_queue[2].id, steer_id);
    assert_eq!(
        live_queue[2].submission_id.as_deref(),
        Some("steer-submission")
    );
    assert!(live_queue[2].pending_steer);
    assert_eq!(read().queued_messages, *live_queue);
    live.cancel_queued_turn("web-queue").unwrap();
    live.cancel_queued_turn(steer_id.strip_prefix("cohub-queued:").unwrap())
        .unwrap();
    live.cancel_queued_turn(queued_id.strip_prefix("cohub-queued:").unwrap())
        .unwrap();
    assert!(live.snapshot().unwrap().follow_up.queue.is_empty());
    live.cancel().unwrap();
    assert_eq!(live.snapshot().unwrap().run_state, RunState::Stopping);
    assert_eq!(read().run_state, RunState::Stopping);
    assert!(read().queued_messages.is_empty());
    live.detach().unwrap();

    server.testing("empty-session");
    let mut draft = CohubSession::open(
        &cfg,
        "cohub-inst",
        CohubOpen::Draft {
            space_id: Some("space-home"),
            model: None,
        },
    )
    .unwrap();
    assert_eq!(
        draft.snapshot().unwrap().conversation.updated_at_unix_ms,
        None
    );
    draft
        .begin_prompt(
            CohubPromptKind::Direct,
            CohubPromptSource::Human,
            &TurnInput {
                text: "First turn".into(),
                effort: None,
                permission_mode: None,
                images: Vec::new(),
            },
            &[],
            None,
        )
        .unwrap();
    prompt_result(&mut draft).unwrap();
    assert!(velune_test_support::wait_until(
        Duration::from_secs(5),
        || {
            draft.poll().unwrap();
            draft.snapshot().unwrap().messages.iter().any(|message| {
            message.blocks.iter().any(|block| matches!(block, MessageBlock::Text { text } if text == "Echo: First turn"))
        })
        }
    ));
    let listed = history::list_projects(&cfg, "cohub-inst", false).unwrap();
    let indexed = listed
        .conversations
        .iter()
        .find(|row| row.id == "cohub-inst:space-home/sess-1")
        .unwrap();
    let shown = &draft.snapshot().unwrap().conversation;
    assert_eq!(shown.id, indexed.id);
    assert_eq!(shown.initiator, Some(Human));
    assert_eq!(indexed.initiator, Some(Human));
    assert!(indexed.updated_at_unix_ms.is_some());
    assert_eq!(shown.updated_at_unix_ms, indexed.updated_at_unix_ms);
    draft.detach().unwrap();

    let after_logout = auth::logout(&cfg).unwrap();
    assert!(!after_logout.configured);
    assert!(!auth::inspect(&cfg).unwrap().configured);
}

#[test]
fn cohub_history_pool_multiplexes_and_uses_legacy_helpers() {
    let root = TempRoot::new("cohub-pool");
    let helper = root.path().join("cohub_history.mjs");
    let mut config = CohubConfig {
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        node_binary: "/usr/bin/python3".into(),
        config_dir: None,
        resources_directory: root.path().to_path_buf(),
        endpoint: Default::default(),
    };
    fs::write(&helper, r#"
import json, os, sys
assert sys.argv[1:] == ["--serve"]
def emit(frame): print(json.dumps(frame), flush=True)
emit({"type":"ready","protocol":1})
a, b = [json.loads(sys.stdin.readline()) for _ in range(2)]
for item in [b, a]:
    emit({"id":item["id"], "ok":True,
          "data":{"activeConversationIds":[item["request"]["runtimeId"], str(os.getpid())]}})
for line in sys.stdin:
    item = json.loads(line)
    emit({"id":item["id"], "ok":True, "data":{"activeConversationIds":[item["request"]["runtimeId"], str(os.getpid())]}})
"#).unwrap();
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| list_active_conversations(&config, "first").unwrap());
        let b = scope.spawn(|| list_active_conversations(&config, "second").unwrap());
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(a[0], "first");
    assert_eq!(b[0], "second");
    assert_eq!(a[1], b[1]);
    assert_eq!(
        list_active_conversations(&config, "warm").unwrap(),
        ["warm", &a[1]]
    );

    let legacy = TempRoot::new("cohub-legacy");
    config.resources_directory = legacy.path().to_path_buf();
    fs::write(
        legacy.path().join("cohub_history.mjs"),
        r#"
import json, sys
request = json.load(sys.stdin)
print(json.dumps({"activeConversationIds":[request["runtimeId"]]}))
"#,
    )
    .unwrap();
    assert_eq!(
        list_active_conversations(&config, "legacy").unwrap(),
        ["legacy"]
    );
    assert_eq!(
        list_active_conversations(&config, "legacy-again").unwrap(),
        ["legacy-again"]
    );
}

#[test]
fn cohub_seeded_send_and_observation_apply_compact_updates_to_the_live_tail() {
    use std::sync::atomic::AtomicBool;

    let root = TempRoot::new("cohub-seeded");
    fs::write(root.path().join("cohub_rpc.mjs"), r#"
import json, sys
def emit(frame): print(json.dumps(frame), flush=True)
def message(id, role, text):
    return {"id":id,"role":role,"completed":role != "assistant" or not id.startswith("cohub-live:"),
            "timestamp_unix_ms":None,"blocks":[{"kind":"text","text":text}]}
def execution(turn, outcome, *messages):
    return {"id":"cohub-turn:"+turn,"kind":"UserTurn","outcome":outcome,"message_ids":[m["id"] for m in messages]}
def snapshot(metadata, messages, records):
    emit({"type":"event","event":"snapshot","snapshot":{
        **metadata, "messages":messages,"executions":{"records":records}}})
init = json.loads(sys.stdin.readline())
assert init["streamUpdates"]
user = message("cohub-user:old","user","Old question")
reply = message("cohub-assistant:old","assistant","Old reply")
anchor = {"id":"cohub-fork-origin:session","role":"system","completed":True,"timestamp_unix_ms":None,
          "blocks":[{"kind":"notice","text":"origin"}]}
active = message("cohub-user:live","user","New question")
saved = message("cohub-assistant:live","assistant","Saved partial")
old_exec = execution("old","completed",user,reply)
live_exec = execution("live",None,active,saved)
messages = [user,reply,anchor,active,saved]
metadata = {"nativeId":"space/session","spaceId":"space","sessionId":"session",
            "title":"Seeded","initiator":"automation","turnRunning":True,"activeTurnStatus":"running"}
seed = init["seed"]
if seed is None:
    snapshot(metadata, messages, [old_exec, live_exec])
else:
    assert init["nativeId"] == "space/session" and seed["title"] == "Seeded"
    assert "messages" not in seed and "executions" not in seed
    assert seed["settledTurnIds"] == ["old"] and seed["activeTurnId"] == "live"
    snapshot({**metadata,"turnId":"live","userMessage":active}, [], [])
    for text in ["First", "Second"]:
        emit({"type":"event","event":"stream_update","update":{
            **metadata,"turnId":"live","userMessage":active,"liveAssistantMessage":message("cohub-live:live","assistant",text)}})
emit({"type":"response","id":init["id"],"ok":True})
for line in sys.stdin:
    call = json.loads(line)
    emit({"type":"response","id":call["id"],"ok":True})
    if call["type"] == "shutdown": break
"#).unwrap();
    let config = CohubConfig {
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        node_binary: "/usr/bin/python3".into(),
        config_dir: None,
        resources_directory: root.path().to_path_buf(),
        endpoint: Default::default(),
    };
    let cold = CohubSession::open(
        &config,
        "cloud",
        CohubOpen::Resume {
            space_id: None,
            native_id: "space/session",
            model: None,
            seed: None,
        },
    )
    .unwrap();
    let seed = cold.snapshot().unwrap();
    assert_eq!(seed.messages.last().unwrap().id, "cohub-assistant:live");
    assert_eq!(
        seed.conversation.initiator,
        Some(velune_conversation::ConversationInitiator::Automation)
    );
    let continuation = crate::cohub::CohubResumeSeed::from_snapshot(seed, None);
    let attached = CohubSession::open(
        &config,
        "cloud",
        CohubOpen::Resume {
            native_id: "space/session",
            space_id: None,
            model: None,
            seed: Some(&continuation),
        },
    )
    .unwrap();
    let observer = CohubSession::open(
        &config,
        "cloud",
        CohubOpen::Observe {
            native_id: "space/session",
            cancelled: &AtomicBool::new(false),
            seed: Some(&continuation),
        },
    )
    .unwrap();
    for bridge in [attached, observer] {
        let snapshot = bridge.snapshot().unwrap();
        assert_eq!(snapshot.run_state, RunState::Running);
        assert!(snapshot.actions.can_switch);
        assert_eq!(snapshot.messages.len(), 2);
        assert_eq!(snapshot.messages[0].id, "cohub-user:live");
        let live = &snapshot.messages[1];
        assert_eq!(live.id, "cohub-live:live");
        assert_eq!(
            live.blocks,
            [MessageBlock::Text {
                text: "Second".into()
            }]
        );
        assert_eq!(
            snapshot.executions.records[0].message_ids,
            ["cohub-user:live", "cohub-live:live"]
        );
        assert_eq!(
            snapshot.transcript_turns[0]
                .last_reply()
                .map(|reply| reply.message_id.as_str()),
            Some(live.id.as_str())
        );
    }
}

pub(super) fn prompt_result(session: &mut CohubSession) -> crate::native::Result<String> {
    let (_, result) = prompt_results(session, 1).pop().unwrap();
    result.map(|receipt| receipt.turn_id)
}

pub(super) fn prompt_results(
    session: &mut CohubSession,
    count: usize,
) -> Vec<(CohubPromptTicket, crate::native::Result<CohubPromptReceipt>)> {
    struct WakeThread(std::thread::Thread);
    impl std::task::Wake for WakeThread {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(std::sync::Arc::new(WakeThread(std::thread::current())));
    session.register_waker(&waker);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut results = Vec::new();
    loop {
        session.poll().unwrap();
        results.extend(session.take_prompt_results(false));
        if results.len() >= count {
            return results;
        }
        assert!(
            Instant::now() < deadline,
            "Cohub prompt receipt did not arrive"
        );
        std::thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

fn pool_config(root: &TempRoot, helper: &str) -> CohubConfig {
    fs::write(root.path().join("cohub_history.mjs"), helper).unwrap();
    CohubConfig {
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        node_binary: "/usr/bin/python3".into(),
        config_dir: None,
        resources_directory: root.path().to_path_buf(),
        endpoint: Default::default(),
    }
}

#[test]
fn cohub_history_pool_reports_why_the_helper_exited() {
    let root = TempRoot::new("cohub-pool-crash");
    let config = pool_config(
        &root,
        r#"
import json, sys
print(json.dumps({"type":"ready","protocol":1}), flush=True)
sys.stdin.readline()
sys.stderr.write("synthetic-failure: helper broke\nAuthorization: Bearer synthetic-credential\n")
sys.stderr.flush()
sys.exit(3)
"#,
    );
    let error = list_active_conversations(&config, "crash")
        .unwrap_err()
        .to_string();
    assert!(error.contains("退出码 3"), "{error}");
    assert!(error.contains("synthetic-failure: helper broke"), "{error}");
    assert!(!error.contains("synthetic-credential"), "{error}");
}

#[test]
fn cohub_history_timeout_keeps_parallel_and_later_requests_on_the_same_helper() {
    let root = TempRoot::new("cohub-pool-isolation");
    let config = pool_config(
        &root,
        r#"
import json, pathlib, sys
def emit(frame): print(json.dumps(frame), flush=True)
def reply(frame):
    emit({"id":frame["id"],"ok":True,"data":{"activeConversationIds":[frame["request"]["runtimeId"]]}})
emit({"type":"ready","protocol":1})
for line in sys.stdin:
    frame = json.loads(line)
    operation = frame["request"]["runtimeId"]
    if operation == "patient":
        patient = frame
        pathlib.Path(__file__).with_name("patient-ready").touch()
    elif operation == "slow":
        slow = frame
    else:
        reply(slow)
        reply(patient)
        reply(frame)
"#,
    );
    let request = |runtime_id, seconds| {
        let mut payload = config.helper_request("list_active");
        payload["runtimeId"] = serde_json::json!(runtime_id);
        let budget = crate::probe::ProbeBudget::new(Duration::from_secs(seconds));
        pool::request(&config, &payload, &budget)
    };
    std::thread::scope(|scope| {
        let patient = scope.spawn(|| request("patient", 6));
        assert!(velune_test_support::wait_until(
            Duration::from_secs(3),
            || { root.path().join("patient-ready").is_file() }
        ));
        assert_eq!(request("slow", 1).unwrap_err().code(), "timeout");
        let later = request("later", 3);
        let patient = patient.join().unwrap();
        assert_eq!(
            patient.unwrap().unwrap()["activeConversationIds"][0],
            "patient"
        );
        assert_eq!(later.unwrap().unwrap()["activeConversationIds"][0], "later");
    });
}

#[test]
fn cohub_history_pool_starts_a_new_helper_after_one_exits() {
    let root = TempRoot::new("cohub-pool-restart");
    let config = pool_config(
        &root,
        r#"
import json, pathlib, sys
print(json.dumps({"type":"ready","protocol":1}), flush=True)
crashed = pathlib.Path(__file__).with_name("crashed")
for line in sys.stdin:
    if not crashed.exists():
        crashed.touch()
        sys.exit(1)
    item = json.loads(line)
    print(json.dumps({"id":item["id"],"ok":True,"data":{"activeConversationIds":["recovered"]}}), flush=True)
"#,
    );
    assert!(list_active_conversations(&config, "first").is_err());
    assert_eq!(
        list_active_conversations(&config, "second").unwrap(),
        ["recovered"]
    );
}

fn check_history_and_fork(cfg: &CohubConfig) {
    let (listing, _) = history::list_projects(cfg, "cohub-inst", false)
        .unwrap()
        .into_parts();
    assert_eq!(listing.default_project_id.as_deref(), Some("space-landing"));
    assert_eq!(listing.projects.len(), 2);
    assert!(listing.projects[0].roots.is_empty());
    assert!(listing.projects.iter().any(|project| {
        project.id == "space-landing"
            && matches!(
                project.kind,
                NativeProjectKind::CohubSpace {
                    is_default: true,
                    ..
                }
            )
    }));
    assert_eq!(listing.conversations.len(), 1);
    assert_eq!(listing.conversations[0].id, "cohub-inst:space-home/sess-1");
    assert_eq!(listing.conversations[0].fork_parent_id, None);
    assert_eq!(
        listing.active_conversation_ids,
        vec!["cohub-inst:space-home/sess-1".to_string()]
    );
    assert_eq!(
        history::list_active_conversations(cfg, "cohub-inst").unwrap(),
        vec!["cohub-inst:space-home/sess-1".to_string()]
    );

    let (read, _) = history::read_session(cfg, "cohub-inst", "space-home/sess-1")
        .unwrap()
        .into_parts();
    assert_eq!(read.history.messages.len(), 3);
    assert_eq!(read.history.messages[0].role, MessageRole::User);
    assert!(read.history.messages[1].blocks.iter().any(|b| matches!(
        b,
        MessageBlock::Tool { title, state: ToolState::Completed, output: Some(out), .. }
            if title == "read_file" && out == "hello readme"
    )));
    assert!(read.history.messages[2].blocks.iter().any(|block| matches!(
        block, MessageBlock::Text { text } if text == "Hi from cloud"
    )));

    let (space_id, forked) = history::fork_conversation(
        cfg,
        "cohub-inst",
        "space-home/sess-1",
        "turn-1",
        "Initial Title (1)",
    )
    .unwrap();
    assert_eq!(space_id, "space-home");
    assert_eq!(forked.summary.id, "cohub-inst:space-home/fork-1");
    assert_eq!(forked.summary.initiator, Some(Human));
    assert_eq!(
        forked.summary.fork_parent_id.as_deref(),
        Some("cohub-inst:space-home/sess-1")
    );
    let (listed_after_fork, _) = history::list_projects(cfg, "cohub-inst", false)
        .unwrap()
        .into_parts();
    let listed_fork = listed_after_fork
        .conversations
        .iter()
        .find(|item| item.id == forked.summary.id)
        .unwrap();
    assert_eq!(listed_fork.fork_parent_id, forked.summary.fork_parent_id);
    assert_eq!(listed_fork.parent_conversation_id, None);
    assert_eq!(forked.history.native_id, "space-home/fork-1");
    assert_eq!(forked.summary.title.display_text(), "Initial Title (1)");
    assert_eq!(
        forked.history.messages[0].branch_point.as_deref(),
        Some("turn-1")
    );
    assert_eq!(
        forked
            .history
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        [
            "cohub-user:turn-1",
            "cohub-assistant:turn-1",
            "cohub-fork-origin:fork-1"
        ],
    );
    let origin = &forked.history.messages[2];
    assert_eq!(origin.role, MessageRole::System);
    assert_eq!(
        origin.blocks,
        [MessageBlock::Notice {
            text: "分叉自 [Initial Title](cohub://spaces/space-home/sessions/sess-1)".into(),
        }],
    );
    assert!(
        forked
            .history
            .executions
            .records
            .iter()
            .all(|record| !record.message_ids.contains(&origin.id))
    );
    let reopened = history::read_session(cfg, "cohub-inst", "space-home/fork-1").unwrap();
    assert_eq!(reopened.history.messages, forked.history.messages);

    let models = history::list_models(cfg, Some("space-home"), None).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].model.id, "cohub::anthropic::claude-sonnet-4");
    assert!(
        !models[0]
            .reasoning_efforts
            .as_ref()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(
        history::list_models(cfg, None, None).unwrap()[0].model.id,
        models[0].model.id
    );

    history::rename_session(cfg, "space-home/sess-1", "Renamed Chat").unwrap();
    history::set_archived(cfg, "space-home/sess-1", true).unwrap();
    let (archived_list, _) = history::list_projects(cfg, "cohub-inst", true)
        .unwrap()
        .into_parts();
    assert_eq!(archived_list.conversations.len(), 1);
    let summary = history::read_summary(cfg, "cohub-inst", "space-home/sess-1")
        .unwrap()
        .unwrap();
    assert_eq!(summary.0.id, "cohub-inst:space-home/sess-1");
    assert_eq!(
        summary.0.title,
        crate::conversation::ConversationTitle::Native("Renamed Chat".into())
    );
    assert!(summary.1);
    for id in ["other-space/sess-1", "space-home/missing"] {
        assert!(
            history::read_summary(cfg, "cohub-inst", id)
                .unwrap()
                .is_none()
        );
    }
    history::set_archived(cfg, "space-home/sess-1", false).unwrap();
    assert!(
        !history::read_summary(cfg, "cohub-inst", "space-home/sess-1")
            .unwrap()
            .unwrap()
            .1
    );
}
