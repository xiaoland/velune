#![cfg(unix)]

#[path = "runtime_contract/claude_native_queue.rs"]
mod claude_native_queue;
#[path = "runtime_contract/claude_wakeups.rs"]
mod claude_wakeups;

#[path = "runtime_contract/queue.rs"]
mod queue;
use queue::FAILED;
use queue::UNPROVEN;
use queue::c02_idle_send;
use queue::c03_c04_fifo_waits_for_receipt;
use queue::c04_disconnect_leaves_delivery_unknown;
use queue::c04_rejection;
use queue::c05_non_success;
use queue::c06_stop;

#[path = "runtime_contract/background.rs"]
mod background;
#[path = "runtime_contract/compaction.rs"]
mod compaction;
#[path = "runtime_contract/history.rs"]
mod history;
#[path = "runtime_contract/history_window.rs"]
mod history_window;
#[path = "runtime_contract/input.rs"]
mod input;
#[path = "runtime_contract/lifecycle.rs"]
mod lifecycle;
#[path = "runtime_contract/reaping.rs"]
mod reaping;
#[path = "runtime_contract/reconnect.rs"]
mod reconnect;
#[path = "runtime_contract/runtime.rs"]
mod runtime;
#[path = "runtime_contract/settings.rs"]
mod settings;

use runtime::{ACP, CLAUDE, CODEX, FENCE, PI, Runtime, Signal};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use velune_application::{
    ApplicationService, ClientViewId, Command, ComposedTurn, DeliveredSnapshot, Failure,
    ModelSelection, Options, Response, RuntimeExecution, RuntimeHome, SendQueueOperation,
    SubmissionReceipt,
    config::RuntimeInstance,
    conversation::{QueuePause, QueueWait, RunState, TurnOutcome},
};
use velune_application_api::ConversationWatch;
use velune_test_support::TempRoot;

const LIMIT: Duration = Duration::from_secs(8);
const RUNTIME_ID: &str = "synthetic";
const AFTER_FAILURE: &str = "must wait for user";
const AFTER_STOP: &str = "stay queued after stop";

type Reply = Receiver<Result<Response, Failure>>;

enum Pending {
    Local(String),
    Server(Reply),
}

struct Peer<'a> {
    runtime: &'a Runtime,
    app: ApplicationService,
    id: String,
    listener: TcpListener,
    wire: Option<BufReader<TcpStream>>,
    root: TempRoot,
    diagnostics: Option<std::sync::Arc<velune_telemetry::ClientTelemetry>>,
}

impl<'a> Peer<'a> {
    fn new(runtime: &'a Runtime) -> Self {
        let mut peer = Self::registered(runtime);
        peer.create();
        peer
    }

    fn create(&mut self) {
        self.id = if let Some(native) = self.runtime.existing {
            format!("{RUNTIME_ID}:{native}")
        } else {
            let Response::CreateConversation(created) = self
                .app
                .execute(
                    ClientViewId("sender".into()),
                    Command::CreateConversation {
                        runtime_id: RUNTIME_ID.into(),
                        cwd: Some(self.root.path().display().to_string()),
                        temporary: false,
                        project: None,
                        selection: (self.runtime.selection)(),
                    },
                )
                .unwrap()
            else {
                panic!("expected a creation response")
            };
            created.snapshot.unwrap().conversation.id
        };
    }

    fn open(root: &TempRoot) -> ApplicationService {
        ApplicationService::open(Options {
            home_directory: root.join("app"),
            resources_directory: root.to_path_buf(),
        })
        .unwrap()
    }

    fn registered(runtime: &'a Runtime) -> Self {
        Self::registered_with(runtime, |_| {})
    }

    fn registered_with(runtime: &'a Runtime, configure: impl FnOnce(&mut Value)) -> Self {
        let root = TempRoot::new("runtime-contract");
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        root.touch("wire");
        // Version probes do not need an interpreter or a control socket.
        let binary = root.executable(
            "peer",
            format!(
                r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo '{}'; exit 0; fi
exec /usr/bin/python3 -S "${{0%/*}}/peer.py" "$@"
"#,
                runtime.version
            ),
        );
        root.write(
            "peer.py",
            include_str!("../../test-support/fixtures/runtime_contract/peer.py"),
        );
        root.write(
            "native.py",
            include_str!("../src/local/restart_resume/fixture.py"),
        );
        let mut gate = runtime.stop.to_vec();
        gate.push(runtime.prompt);
        gate.extend(runtime.gates);
        let mut config = json!({"port":listener.local_addr().unwrap().port(),
            "gate":gate,"envelope":(runtime.envelope)(),
            "fixture":(runtime.fixture)(root.path())});
        configure(&mut config);
        root.write("peer.json", config.to_string());
        let diagnostics = config.get("gatewayProbe").map(|_| {
            velune_telemetry::ClientTelemetry::open_service(
                &root.join("app"),
                velune_telemetry::TelemetryIdentity::new("test", "upstream-failure").unwrap(),
                None,
            )
            .unwrap()
        });
        let app = if let Some(owner) = &diagnostics {
            ApplicationService::open_with_telemetry(
                Options {
                    home_directory: root.join("app"),
                    resources_directory: root.to_path_buf(),
                },
                owner.clone(),
            )
            .unwrap()
        } else {
            Self::open(&root)
        };
        let config = RuntimeInstance {
            enabled: true,
            id: RUNTIME_ID.into(),
            name: runtime.name.into(),
            type_id: runtime.kind,
            gateway_id: "default".into(),
            settings: [
                ("binary".into(), binary.display().to_string()),
                ("agentDir".into(), root.dir("native").display().to_string()),
            ]
            .into(),
        };
        let execution = RuntimeExecution {
            home: RuntimeHome::Managed { remote_root: None },
            ..Default::default()
        };
        let view = ClientViewId("sender".into());
        app.execute(view, (runtime.register)(&root, config, execution))
            .unwrap();
        Self {
            runtime,
            app,
            id: String::new(),
            listener,
            wire: None,
            root,
            diagnostics,
        }
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        self.root
            .read("wire")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|frame| frame["method"] == method)
            .collect()
    }

    fn writes(&self) -> Vec<String> {
        let runtime = self.runtime;
        self.root
            .read("wire")
            .lines()
            .filter_map(|line| {
                let frame: Value = serde_json::from_str(line).unwrap();
                let method = frame["method"].as_str()?;
                (method == runtime.creation
                    || method == runtime.prompt
                    || runtime.stop.contains(&method)
                    || runtime.gates.contains(&method))
                .then(|| method.to_owned())
            })
            .collect()
    }

    fn execute(&self, command: Command) -> Result<Response, Failure> {
        self.app.execute(ClientViewId("observer".into()), command)
    }

    fn begin(&self, command: Command) -> Reply {
        self.begin_as("sender", command)
    }

    fn begin_as(&self, view: &'static str, command: Command) -> Reply {
        let app = self.app.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = app.execute(ClientViewId(view.into()), command);
            let _ = tx.send(result);
        });
        rx
    }

    fn read(&mut self, expected: &str) -> Value {
        let wire = self.wire.get_or_insert_with(|| {
            let listener = self.listener.try_clone().unwrap();
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let _ = tx.send(listener.accept());
            });
            let (stream, _) = rx
                .recv_timeout(LIMIT)
                .unwrap_or_else(|_| {
                    panic!(
                        "{} never sent {expected}: {}",
                        self.runtime.name,
                        self.root.read("wire")
                    )
                })
                .unwrap();
            stream.set_nodelay(true).unwrap();
            stream.set_read_timeout(Some(LIMIT)).unwrap();
            stream.set_write_timeout(Some(LIMIT)).unwrap();
            BufReader::new(stream)
        });
        let mut line = String::new();
        wire.read_line(&mut line).unwrap_or_else(|error| {
            panic!("{} waiting for {expected}: {error}", self.runtime.name)
        });
        serde_json::from_str(&line).unwrap_or_else(|error| {
            panic!(
                "{} waiting for {expected}: {error}; {line:?}",
                self.runtime.name
            )
        })
    }

    fn native(&mut self, frame: Value) {
        let stream = self.wire.as_mut().unwrap().get_mut();
        let mut line = serde_json::to_vec(&frame).unwrap();
        line.push(b'\n');
        stream.write_all(&line).unwrap();
    }

    fn signal(&mut self, signal: Signal, request: &Value) {
        for frame in (self.runtime.frames)(signal, request) {
            self.native(frame);
        }
    }

    fn foreign_receipt(&mut self, request: &Value) {
        self.signal(Signal::Unrelated, request);
        self.fence();
    }

    fn fence(&mut self) {
        (self.runtime.fence)(self);
        let frame = self.read(FENCE);
        assert_eq!(
            frame["id"], FENCE,
            "unexpected request before marker: {frame}"
        );
    }

    fn prompt(&mut self, text: &str) -> Value {
        let request = self.read(text);
        assert_eq!(
            (
                request["method"].as_str(),
                request.pointer(self.runtime.text).and_then(Value::as_str)
            ),
            (Some(self.runtime.prompt), Some(text)),
            "unexpected native request"
        );
        request
    }

    fn send(&self, text: &str) -> Reply {
        self.send_input(input(text))
    }

    fn send_input(&self, turn: ComposedTurn) -> Reply {
        self.begin(Command::SendTurn {
            submission_id: None,
            source_runtime_id: RUNTIME_ID.into(),
            conversation_id: self.id.clone(),
            target_runtime_id: RUNTIME_ID.into(),
            selection: (self.runtime.selection)(),
            turn,
        })
    }

    fn start_turn(&mut self, text: &str) -> Value {
        self.start_input(input(text))
    }

    fn start_input(&mut self, input: ComposedTurn) -> Value {
        let text = input.text.clone();
        let result = self.send_input(input);
        let turn = self.prompt(&text);
        self.signal(Signal::Accepted, &turn);
        response(result).unwrap();
        self.signal(Signal::Echo, &turn);
        turn
    }

    fn queue(&mut self, text: &str) -> String {
        if let Some(server) = self.runtime.server_queue {
            return (server.enqueue)(self, text);
        }
        self.queue_with(text, (self.runtime.selection)())
    }

    fn add(&self, text: &str, submission: &str, selection: Option<ModelSelection>) -> Command {
        self.add_input(input(text), submission, selection)
    }

    fn add_input(
        &self,
        turn: ComposedTurn,
        submission: &str,
        selection: Option<ModelSelection>,
    ) -> Command {
        Command::EditSendQueue {
            submission_id: Some(submission.into()),
            runtime_id: RUNTIME_ID.into(),
            conversation_id: self.id.clone(),
            operation: SendQueueOperation::Add {
                source_runtime_id: RUNTIME_ID.into(),
                target_runtime_id: RUNTIME_ID.into(),
                selection,
                turn,
            },
        }
    }

    fn queue_with(&self, text: &str, selection: Option<ModelSelection>) -> String {
        Self::queued(text, self.execute(self.add(text, text, selection)).unwrap())
    }

    fn queued(submission: &str, response: Response) -> String {
        let Response::EditSendQueue(result) = response else {
            panic!("expected an enqueue response")
        };
        let Some(SubmissionReceipt::Queued { queue_id }) = result.submission_receipt else {
            panic!(
                "expected a queue receipt for {submission}, got {:?}",
                result.submission_receipt
            )
        };
        let snapshot = result.snapshot.unwrap();
        assert_eq!(
            snapshot
                .follow_up
                .queue
                .iter()
                .find(|item| item.id == queue_id)
                .and_then(|item| item.submission_id.as_deref()),
            Some(submission),
            "C03 queue receipt must identify the submitted request"
        );
        queue_id
    }

    fn dispatch_head(&mut self, text: &str, reject_model: Option<&str>) -> (Pending, Value) {
        let first = self.start_turn("foreground");
        if let Some(server) = self.runtime.server_queue {
            let (request, result) = (server.submit)(self, text);
            return (Pending::Server(result), request);
        }
        let selection = reject_model
            .map(|model| ModelSelection::Native {
                provider_id: None,
                model_id: model.into(),
            })
            .or_else(self.runtime.selection);
        let head = self.queue_with(text, selection);
        self.signal(Signal::Completed, &first);
        let request = if let Some(model) = reject_model {
            let setting = self.read("set_model");
            assert_eq!(setting["request"]["model"], model);
            setting
        } else {
            self.prompt(text)
        };
        (Pending::Local(head), request)
    }

    fn snapshot(&self) -> Result<DeliveredSnapshot, Failure> {
        read_snapshot(|command| self.execute(command), &self.id)
    }

    fn snapshot_when(
        &self,
        expectation: &str,
        ready: impl Fn(&DeliveredSnapshot) -> bool,
    ) -> DeliveredSnapshot {
        wait_for_snapshot(
            |command| self.execute(command),
            &self.id,
            expectation,
            ready,
        )
    }

    fn after_disconnect(
        &self,
        expectation: &str,
        ready: impl Fn(&DeliveredSnapshot) -> bool,
    ) -> DeliveredSnapshot {
        let consumed_exit = std::cell::Cell::new(false);
        wait_for_snapshot(
            |command| {
                let result = self.execute(command.clone());
                // The first drain can report EOF while committing the disconnected snapshot.
                if matches!(command, Command::ReadSnapshot { .. })
                    && result.as_ref().is_err_and(|error| {
                        error
                            .message
                            .starts_with("运行时事件读取失败：运行时进程已退出")
                    })
                    && !consumed_exit.replace(true)
                {
                    return self.execute(command);
                }
                result
            },
            &self.id,
            expectation,
            ready,
        )
    }

    fn stop(&mut self) -> DeliveredSnapshot {
        (self.runtime.before_stop)(self);
        let result = self.cancel();
        for method in self.runtime.stop {
            let stop = self.read(method);
            assert_eq!(stop["method"], *method);
            self.signal(Signal::StopAccepted, &stop);
        }
        let Response::Cancel(stopped) = response(result).unwrap() else {
            panic!("stop response")
        };
        stopped.snapshot.unwrap()
    }

    fn cancel(&self) -> Reply {
        self.begin(Command::Cancel {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: self.id.clone(),
        })
    }

    fn disconnect(&mut self) {
        self.wire.take();
    }

    #[track_caller]
    fn expect_eof(&mut self) {
        let mut unexpected = String::new();
        let result = self.wire.take().unwrap().read_line(&mut unexpected);
        assert!(
            matches!(result, Ok(0))
                || result.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset),
            "expected native connection to close, received {unexpected}"
        );
    }

    #[track_caller]
    fn claude_idle_retained(&mut self) {
        assert_eq!(self.runtime.name, "claude");
        let launches = self.requests("initialize");
        self.native(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        self.fence();
        let pids = |requests: Vec<Value>| {
            requests
                .into_iter()
                .map(|r| r["pid"].as_u64().unwrap())
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(pids(self.requests("initialize")), pids(launches));
    }

    #[track_caller]
    fn done_retained(&mut self) {
        if self.runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
            self.claude_idle_retained();
            self.app.close(false).unwrap();
            self.expect_eof();
        } else {
            self.done();
        }
    }

    fn done(&mut self) {
        (self.runtime.finish)(self);
        self.app.close(false).unwrap();
    }
}

fn read_snapshot(
    execute: impl Fn(Command) -> Result<Response, Failure>,
    id: &str,
) -> Result<DeliveredSnapshot, Failure> {
    let Response::ReadSnapshot(result) = execute(Command::ReadSnapshot {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.into(),
    })?
    else {
        panic!("expected a snapshot")
    };
    Ok(result.snapshot.unwrap())
}

fn wait_for_snapshot(
    execute: impl Fn(Command) -> Result<Response, Failure>,
    id: &str,
    expectation: &str,
    ready: impl Fn(&DeliveredSnapshot) -> bool,
) -> DeliveredSnapshot {
    let deadline = Instant::now() + LIMIT;
    loop {
        let snapshot =
            read_snapshot(&execute, id).unwrap_or_else(|error| panic!("{expectation}: {error:?}"));
        if ready(&snapshot) {
            return snapshot;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "{id} {expectation}: {:?} {:?}",
            snapshot.run_state,
            snapshot.follow_up
        );
        execute(Command::AwaitChanges {
            topics: Vec::new(),
            list: None,
            composer: None,
            conversations: vec![ConversationWatch {
                observation_cursor: 0,
                runtime_id: RUNTIME_ID.into(),
                conversation_id: id.into(),
                since: snapshot.cursor,
            }],
            wait_ms: remaining.as_millis() as u32,
        })
        .unwrap();
    }
}

fn input(text: &str) -> ComposedTurn {
    ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        effort: None,
        permission_mode: None,
        attachments: vec![],
    }
}

#[track_caller]
fn response(rx: Reply) -> Result<Response, Failure> {
    rx.recv_timeout(LIMIT)
        .expect("public command did not finish")
}

fn queue_ids(snapshot: &DeliveredSnapshot) -> Vec<&str> {
    snapshot
        .follow_up
        .queue
        .iter()
        .map(|item| item.id.as_str())
        .collect()
}

fn first_turn_ended(snapshot: &DeliveredSnapshot) -> bool {
    snapshot
        .transcript_turns
        .first()
        .is_some_and(|turn| !turn.is_running)
}

fn check_stopping(runtime: &Runtime, force: bool) {
    let stopping = c06_stop(runtime, force);
    assert_eq!(
        (stopping.run_state, stopping.actions.can_cancel),
        (RunState::Stopping, runtime.can_cancel_while_stopping)
    );
}

macro_rules! cases {
    ($runtime:ident, $terminal:ident, $rejection:ident, $terminal_case:ident $(, #[$issue:meta])?) => {
        #[test]
        fn c01_first_identity() { input::first_identity(&$runtime, false); }
        #[test]
        fn c01_lost_receipt() { input::first_identity(&$runtime, true); }
        #[test]
        fn c11_compact() { compaction::compact(&$runtime,compaction::End::Success); }
        #[test]
        fn c07_background() { background::stops(&$runtime); }
        #[test]
        fn c08_steer() { input::steer(&$runtime); }
        #[test]
        fn c09_edit_preflight() { history::replace(&$runtime,history::Edit::Preflight); }
        #[test]
        fn c10_settings() { settings::switch(&$runtime,true); }
        #[test]
        fn c10_unconfirmed_settings() { settings::switch(&$runtime,false); }
        #[test]
        fn c02_idle_send() {
            super::c02_idle_send(&$runtime);
        }
        #[test]
        fn c03_c04_fifo_waits_for_receipt() {
            super::c03_c04_fifo_waits_for_receipt(&$runtime);
        }
        #[test]
        fn $rejection() {
            super::c04_rejection(&$runtime);
        }
        #[test]
        fn c04_disconnect_leaves_delivery_unknown() {
            super::c04_disconnect_leaves_delivery_unknown(&$runtime);
        }
        #[test]
        fn $terminal_case() {
            super::c05_non_success(&$runtime, $terminal);
        }
        #[test]
        $(#[$issue])?
        fn c06_graceful_stop() {
            check_stopping(&$runtime, false);
        }
    };
}

macro_rules! contract {
    ($module:ident, $runtime:ident, $terminal:ident $(, #[$issue:meta])?) => {
        mod $module {
            use super::*;
            cases!($runtime, $terminal, c04_rejection_retains_head, c05_unproven_terminal_pauses_tail $(, #[$issue])?);
        }
    };
}

#[path = "runtime_contract/cohub.rs"]
mod cohub;
#[path = "runtime_contract/devin.rs"]
mod devin;

contract!(codex, CODEX, UNPROVEN);
contract!(acp, ACP, UNPROVEN);
contract!(claude, CLAUDE, FAILED);
contract!(pi, PI, UNPROVEN);

#[test]
fn pi_c06_abort_waits_for_agent_settled() {
    let mut peer = Peer::new(&PI);
    let turn = peer.start_turn("foreground");
    let head = peer.queue(AFTER_STOP);
    let stopping = peer.stop();
    assert!(
        stopping.transcript_turns[0].is_running,
        "abort ACK is not a terminal"
    );

    peer.native(json!({"type":"turn_start"}));
    peer.fence();
    let Response::Cancel(repeated) = response(peer.cancel()).unwrap() else {
        panic!("repeat stop response")
    };
    let repeated = repeated.snapshot.unwrap();
    assert_eq!(repeated.run_state, RunState::Stopping);
    assert!(!repeated.actions.can_cancel);
    assert!(repeated.transcript_turns[0].is_running);

    peer.signal(Signal::Cancelled, &turn);
    let ended = peer.snapshot_when("stop ended the turn", first_turn_ended);
    assert_eq!(
        ended.transcript_turns[0].outcome,
        Some(TurnOutcome::Cancelled)
    );
    assert_eq!(ended.follow_up.paused, Some(QueuePause::TurnStopped));
    assert_eq!(queue_ids(&ended), [head.as_str()]);
    peer.done();
    assert_eq!(peer.requests("clear_queue").len(), 1);
    assert_eq!(peer.requests("abort").len(), 1);
}

#[test]
fn pi_c06_late_abort_preserves_terminal() {
    let mut peer = Peer::new(&PI);
    let turn = peer.start_turn("foreground");
    let stop = peer.cancel();
    let clear = peer.read("clear_queue");
    assert_eq!(clear["method"], "clear_queue");
    peer.signal(Signal::StopAccepted, &clear);
    let abort = peer.read("abort");
    assert_eq!(abort["method"], "abort");
    peer.signal(Signal::Cancelled, &turn);
    peer.snapshot_when("settled before abort ACK", first_turn_ended);

    peer.signal(Signal::StopAccepted, &abort);
    let Response::Cancel(stopped) = response(stop).unwrap() else {
        panic!("stop response")
    };
    let ended = stopped.snapshot.unwrap();
    assert_eq!(ended.run_state, RunState::Idle);
    assert!(!ended.actions.can_cancel);
    assert_eq!(
        ended.transcript_turns[0].outcome,
        Some(TurnOutcome::Cancelled)
    );
    peer.done();
}

#[test]
fn acp_c06_force_end() {
    check_stopping(&ACP, true);
}

#[path = "runtime_contract/upstream_failure.rs"]
mod upstream_failure;
