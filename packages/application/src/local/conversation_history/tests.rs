use super::*;
use velune_test_support::TempRoot;

const RUNTIME: &str = "synthetic-claude";
const NATIVE: &str = "00000000-0000-4000-8000-0000000000a1";

struct Fixture {
    app: crate::Application,
    root: TempRoot,
    id: String,
}

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("history-reload-owner");
        let mut app = crate::Application::open(crate::Options {
            home_directory: root.dir("state"),
            resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources"),
        })
        .unwrap();
        let agent_dir = root.dir("agent");
        app.runtime.runtime_instances.push(RuntimeInstance {
            enabled: true,
            id: RUNTIME.into(),
            name: "Synthetic Claude".into(),
            type_id: RuntimeKind::ClaudeCode,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/not-executed".into()),
                ("agentDir".into(), agent_dir.to_string_lossy().into_owned()),
            ]),
        });
        let id = format!("{RUNTIME}:{NATIVE}");
        let mut fixture = Self { app, root, id };
        fixture.write_history(1);
        let snapshot = fixture
            .app
            .runtime
            .read_history(RUNTIME, &fixture.id)
            .unwrap();
        fixture.app.runtime.present_history(snapshot, None);
        fixture
    }

    fn write_history(&self, count: u8) {
        let project = self.root.dir("agent/projects/synthetic");
        let records = (1..=count)
            .map(|turn| {
                serde_json::json!({
                    "uuid": format!("user-{turn}"),
                    "parentUuid": (turn > 1).then(|| format!("user-{}", turn - 1)),
                    "sessionId": NATIVE,
                    "cwd": project,
                    "type": "user",
                    "timestamp": format!("2026-01-0{turn}T00:00:00Z"),
                    "message": { "role": "user", "content": format!("message {turn}") },
                })
                .to_string()
            })
            .collect::<Vec<_>>();
        self.root.write(
            project.join(format!("{NATIVE}.jsonl")),
            records.join("\n") + "\n",
        );
    }
}

#[test]
fn reaped_history_reopens_in_the_same_session_and_never_switches_back() {
    let mut fixture = Fixture::new();
    let original = fixture.app.runtime.session.key;
    // A close receipt marks the retained projection for reread after the writer exits.
    fixture.app.runtime.session.history_requires_reload = true;
    fixture.write_history(2);
    let core = &mut fixture.app.runtime;
    let ConversationRead::Load(read) = core
        .prepare_conversation_read(RUNTIME, &fixture.id)
        .unwrap()
    else {
        panic!("closed writer requires fresh history");
    };
    let opened = core
        .finish_conversation_read(read.load())
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(opened.messages.len(), 2);
    // Exercise both focus paths: querying immediately and switching away and back.
    for _ in 0..3 {
        let snapshot = core
            .queried_snapshot(RUNTIME, &fixture.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            snapshot.messages.len(),
            2,
            "the earlier retained owner reappeared"
        );
        core.focus_new();
        core.focus_conversation(&fixture.id);
        assert!(core.session.key == original);
    }
    assert!(!core.session.history_requires_reload);
}

#[test]
fn timeout_does_not_block_messages_from_the_current_execution_projection() {
    let mut fixture = Fixture::new();
    // Simulate the retained view of an execution whose connection has been lost.
    fixture.app.runtime.session.history_requires_reload = true;
    let id = fixture.id.clone();
    let core = &mut fixture.app.runtime;
    let timeout = RuntimeError::from(
        crate::Failure::new(crate::FailureClass::Unavailable, "synthetic helper timeout")
            .with_code("timeout"),
    );
    let failure = core
        .report_history_validation(RUNTIME, &id, true, Err::<(), _>(timeout))
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(failure).phase,
        "history_source_validation"
    );
    assert!(
        core.take_source_refresh().is_none(),
        "failed history is not immediately retried"
    );

    // New content from the execution is already owned by this same projection.
    fixture.write_history(2);
    let core = &mut fixture.app.runtime;
    let newer = core.read_history(RUNTIME, &id).unwrap();
    let current = core.session.history_mut().unwrap();
    current.messages = newer.messages.clone();
    current.run_state = RunState::Running;
    current.actions.can_cancel = true;
    current.revision += 1;
    for _ in 0..3 {
        let snapshot = core.queried_snapshot(RUNTIME, &id).unwrap().unwrap();
        assert_eq!(snapshot.messages.len(), 2);
    }
    let ConversationRead::Ready(opened) = core.prepare_conversation_read(RUNTIME, &id).unwrap()
    else {
        panic!("reopen must use the current running projection");
    };
    assert_eq!(opened.snapshot.unwrap().messages.len(), 2);
    core.session.history_mut().unwrap().run_state = RunState::Idle;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (id, runtime, generation) = loop {
        if let Some(request) = core.take_source_refresh() {
            break request;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "retry did not become due"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let ConversationRead::Load(read) = core.prepare_source_refresh(&runtime, &id).unwrap() else {
        panic!("the source owner must validate after the execution ends");
    };
    let recovered = core.finish_source_refresh(read.load(), generation).unwrap();
    assert_eq!(recovered.snapshot.unwrap().messages.len(), 2);
    assert!(core.session.history_validation_failure.is_none());
    assert!(!core.session.history_requires_reload);
}

#[test]
fn successive_execution_yields_do_not_back_off_the_next_history_read() {
    use std::time::{Duration, Instant};

    let mut fixture = Fixture::new();
    fixture.write_history(2);
    let core = &mut fixture.app.runtime;
    core.observed_source_changed(&fixture.id);
    for attempt in 0..3 {
        let deadline = Instant::now() + Duration::from_secs(6);
        let (id, runtime, generation) = loop {
            if let Some(request) = core.take_source_refresh() {
                break request;
            }
            assert!(
                Instant::now() < deadline,
                "yield {attempt} did not become due"
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        let ConversationRead::Load(read) = core.prepare_source_refresh(&runtime, &id).unwrap()
        else {
            panic!("idle history must be read");
        };
        let loaded = read.load();
        let history = core.session.history_mut().unwrap();
        history.run_state = RunState::Running;
        history.actions.can_cancel = true;
        let retained = core.finish_source_refresh(loaded, generation).unwrap();
        assert_eq!(retained.snapshot.unwrap().messages.len(), 1);
        assert!(core.session.history_validation_failure.is_none());
        assert!(core.take_source_refresh().is_none(), "yield must not spin");
        let history = core.session.history_mut().unwrap();
        history.run_state = RunState::Idle;
        history.actions.can_cancel = false;
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    let (id, runtime, generation) = loop {
        if let Some(request) = core.take_source_refresh() {
            break request;
        }
        assert!(
            Instant::now() < deadline,
            "execution ended but successful history reads accumulated failure backoff"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    let ConversationRead::Load(read) = core.prepare_source_refresh(&runtime, &id).unwrap() else {
        panic!("idle history must be read");
    };
    let refreshed = core.finish_source_refresh(read.load(), generation).unwrap();
    assert_eq!(refreshed.snapshot.unwrap().messages.len(), 2);
}

#[test]
fn known_cage_outage_reports_failure_for_refresh_and_keeps_history_readable() {
    let mut fixture = Fixture::new();
    let core = &mut fixture.app.runtime;
    let outage = RuntimeError::from(
        crate::Failure::new(crate::FailureClass::Unavailable, "synthetic Cage outage")
            .with_code("cage_guest_unavailable"),
    );
    let _ = core.report_history_validation(RUNTIME, &fixture.id, true, Err::<(), _>(outage));
    assert!(core.cage_history_blocked(RUNTIME));
    let ConversationRead::Ready(retained) = core
        .prepare_conversation_read(RUNTIME, &fixture.id)
        .unwrap()
    else {
        panic!("automatic reopen uses retained history during known outage");
    };
    assert_eq!(retained.snapshot.unwrap().messages.len(), 1);
    let Err(error) = core.prepare_conversation_refresh(RUNTIME, &fixture.id) else {
        panic!("explicit refresh must report the known outage");
    };
    assert_eq!(crate::Failure::from(error).code, "cage_guest_unavailable");
    assert!(core.take_source_refresh().is_none());
    assert_eq!(
        core.queried_snapshot(RUNTIME, &fixture.id)
            .unwrap()
            .unwrap()
            .messages
            .len(),
        1
    );
}
