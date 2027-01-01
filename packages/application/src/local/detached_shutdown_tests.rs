use super::*;
use crate::{
    Application, ApplicationService, ClientViewId, Command, ComposedTurn, Options, Response,
    ShutdownImpact, SnapshotUpdate, TranscriptCursor,
};
use std::time::Duration;
use velune_application_api::{
    DeliveredBlock, DeliveredSnapshot,
    runtime_catalog::{
        AgentHarness, AgentRuntime, HarnessHomePolicy, HarnessRuntimeBinding,
        RuntimeEnvironmentSpec,
    },
};
use velune_conversation::{RunState, RuntimeInteractionReply};
use velune_test_support::TempRoot;

mod ordering;
mod reconnect;
mod recovery;

const RUNTIME: &str = "synthetic-claude";

const SSH: &str = r#"#!/bin/sh
if [ -f "${0%/*}/offline" ]; then touch "${0%/*}/offline-attempt"; exit 255; fi
while [ "$#" -gt 0 ]; do
    remote=$1
    case "$1" in
        -M) mode=master ;;
        -S) shift; socket=$1 ;;
        -R) shift; port=${1##*:} ;;
    esac
    shift
done
case "$mode" in
    master) touch "$socket"; exec /bin/sleep 60 ;;
esac
# Guest and host share this test's actual loopback listener.
if [ -n "$port" ]; then printf '%s\n' "$port"; exit 0; fi
if [ -f "${0%/*}/trace-relays" ]; then
    # Run the original loader with a probe that identifies only the relay.
    exec /bin/sh -c "exec python3 '${0%/*}/relay-probe' ${remote#python3 -c }"
fi
exec /bin/sh -c "$remote"
"#;

const RELAY_PROBE: &str = r#"
import os, pathlib, sys

def trace(frame, event, _arg):
    if event == 'call' and frame.f_code.co_filename == 'remote_bootstrap.py' \
            and frame.f_code.co_name == 'relay_detached' and frame.f_locals['interactive']:
        pathlib.Path(__file__).with_name('relay-pid').write_text(str(os.getpid()))

sys.setprofile(trace)
exec(sys.argv[1])
"#;

const CLAUDE: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, re, signal, sys, threading, time, uuid

root = pathlib.Path(__file__).resolve().parent
if '--version' in sys.argv:
    print('2.1.327 (Claude Code)')
    sys.exit(0)
signal.alarm(60)
cwd = os.getcwd()
mcp = False
user = None
history = None
parent = None
output = threading.Lock()

def emit(record):
    with output:
        print(json.dumps(record), flush=True)

def note(name):
    with (root / 'wire').open('a') as out:
        out.write(name + '\n')

def append(record):
    with history.open('a') as out:
        out.write(json.dumps(record) + '\n')

def finish():
    reply = {
        'type': 'assistant', 'uuid': str(uuid.uuid4()),
        'parentUuid': parent, 'sessionId': user['session_id'],
        'cwd': cwd, 'timestamp': '2026-01-01T00:00:01Z',
        'message': {'id': 'synthetic-result', 'role': 'assistant', 'model': 'synthetic',
                    'stop_reason': 'end_turn', 'content': [{'type': 'text', 'text': 'guest result'}]},
    }
    append(reply)
    emit(reply)
    emit({'type': 'result', 'subtype': 'success', 'is_error': False,
          'session_id': user['session_id'], 'user_message_uuid': user['uuid']})
    emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'})
    (root / 'completed').touch()

def wait_for_release():
    global parent
    if (root / 'trace-relays').exists():
        while not (root / 'progress').exists():
            time.sleep(.02)
        reply = {
            'type': 'assistant', 'uuid': str(uuid.uuid4()), 'parentUuid': parent,
            'sessionId': user['session_id'], 'cwd': cwd,
            'message': {'id': 'offline-work', 'role': 'assistant', 'model': 'synthetic',
                        'stop_reason': 'tool_use',
                        'content': [{'type': 'thinking', 'thinking': 'guest offline progress'}]},
        }
        if (root / 'fail-once').exists():
            emit({'type': 'stream_event', 'event': {'type': 'message_start',
                  'message': {'id': 'offline-work', 'model': 'synthetic'}}})
            emit({'type': 'stream_event', 'event': {'type': 'content_block_delta', 'index': 0,
                  'delta': {'type': 'thinking_delta', 'thinking': 'guest offline progress'}}})
        else:
            parent = reply['uuid']
            append(reply)
            emit(reply)
        emit({'type': 'control_request', 'request_id': 'offline-approval',
              'request': {'subtype': 'can_use_tool', 'tool_name': 'Bash',
                          'input': {'command': 'true'}}})
        (root / 'progress-written').touch()
    while not (root / 'release').exists():
        time.sleep(.02)
    finish()
    os._exit(0)

for line in sys.stdin:
    frame = json.loads(line)
    kind = frame.get('type')
    if kind == 'control_request':
        method = frame['request']['subtype']
        response = {}
        if method == 'initialize':
            response = {'models': []}
        elif method == 'mcp_status':
            response = {'mcpServers': [{'name': 'velune', 'status': 'connected'}] if mcp else []}
        elif method == 'mcp_set_servers':
            mcp = True
            response = {'errors': {}}
            note('mcp')
        elif method == 'interrupt':
            note('interrupt')
        emit({'type': 'control_response', 'response': {
            'subtype': 'success', 'request_id': frame['request_id'], 'response': response}})
        if method == 'interrupt':
            emit({'type': 'result', 'subtype': 'error_during_execution',
                  'terminal_reason': 'aborted_tools', 'is_error': True,
                  'session_id': user['session_id'], 'user_message_uuid': user['uuid']})
            emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'})
    elif kind == 'user':
        note('user')
        (root / 'child-pid').write_text(str(os.getpid()))
        user = frame
        slug = re.sub(r'[^a-zA-Z0-9]', '-', cwd)
        project = pathlib.Path(os.environ.get('CLAUDE_CONFIG_DIR',
                                              pathlib.Path.home() / '.claude')) / 'projects' / slug
        project.mkdir(parents=True, exist_ok=True)
        history = project / (user['session_id'] + '.jsonl')
        previous = json.loads(history.read_text().splitlines()[-1])['uuid'] if history.exists() else None
        if user['message']['content']:
            parent = user['uuid']
            append(dict(user, parentUuid=previous, cwd=cwd, sessionId=user['session_id'],
                        timestamp='2026-01-01T00:00:00Z'))
        else:
            parent = previous
        emit({'type': 'system', 'subtype': 'init', 'session_id': user['session_id']})
        emit({'type': 'command_lifecycle', 'state': 'started',
              'session_id': user['session_id'], 'command_uuid': user['uuid']})
        if (root / 'fail-once').exists() and user['message']['content']:
            error = {
                'type': 'assistant', 'uuid': str(uuid.uuid4()),
                'parentUuid': parent, 'sessionId': user['session_id'], 'cwd': cwd,
                'isApiErrorMessage': True, 'message': {'id': 'rate-limit', 'model': '<synthetic>',
                    'stop_reason': 'stop_sequence', 'content': "You've hit your 5-hour limit"},
            }
            append(error)
            emit(error)
            emit({'type': 'result', 'subtype': 'error_during_execution', 'is_error': True})
            emit({'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'})
        elif (root / 'finish-when-released').exists():
            threading.Thread(target=wait_for_release, daemon=True).start()
        else:
            emit({'type': 'control_request', 'request_id': 'guest-approval',
                  'request': {'subtype': 'can_use_tool', 'tool_name': 'Bash',
                              'input': {'command': 'true'}}})
    elif kind == 'control_response' and frame['response']['request_id'] == 'guest-approval':
        note('approval')
        finish()
"#;

struct Fixture {
    root: TempRoot,
    view: ClientViewId,
}

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("detached-shutdown");
        for (filename, script) in [
            ("ssh", SSH),
            ("claude", CLAUDE),
            ("relay-probe", RELAY_PROBE),
        ] {
            root.executable(filename, script);
        }
        Self {
            root,
            view: ClientViewId("detached-shutdown".into()),
        }
    }

    fn options(&self) -> Options {
        Options {
            home_directory: self.root.join("app"),
            resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources"),
        }
    }

    fn open(&self) -> Application {
        Application::open(self.options()).unwrap()
    }

    fn configure(&self, app: &mut Application, host_loopback: bool) {
        let binary = self.path("ssh");
        let destination = "synthetic.invalid".into();
        let managed_home_root = Some(self.path("guest-home"));
        let remote_resources_directory = Some(self.path("guest-resources"));
        let spec = if host_loopback {
            RuntimeEnvironmentSpec::Ssh {
                binary,
                destination,
                port: None,
                managed_home_root,
                remote_resources_directory,
            }
        } else {
            RuntimeEnvironmentSpec::ClaudeCage {
                binary,
                destination,
                port: None,
                managed_home_root,
                remote_resources_directory,
                cage_binary: None,
                profile_or_instance: None,
                allow_host_loopback_tunnel: false,
            }
        };
        app.runtime
            .upsert_agent_runtime(AgentRuntime {
                id: "guest".into(),
                name: "Synthetic guest".into(),
                spec,
                environment_settings: Default::default(),
                built_in: false,
                enabled: true,
            })
            .unwrap();
        app.runtime
            .upsert_agent_harness(AgentHarness {
                id: RUNTIME.into(),
                name: "Synthetic Claude".into(),
                enabled: true,
                type_id: RuntimeKind::ClaudeCode,
                gateway_id: "default".into(),
                runtime_binding: HarnessRuntimeBinding::Bound {
                    runtime_id: "guest".into(),
                    home: HarnessHomePolicy::Managed,
                },
                legacy_execution_raw: None,
                settings: BTreeMap::from([("binary".into(), self.path("claude"))]),
            })
            .unwrap();
    }

    fn path(&self, name: &str) -> String {
        self.root.join(name).to_str().unwrap().to_owned()
    }

    fn touch(&self, name: &str) {
        self.root.touch(name);
    }

    fn read(&self, app: &mut Application, id: &str) -> Result<DeliveredSnapshot, crate::Failure> {
        let result = app
            .runtime
            .serve(Focus::Conversation(id.into()), Login::Blocks, |core| {
                core.open_conversation(RUNTIME, id)
            })
            .map_err(crate::Failure::from)?;
        Ok(result.snapshot.unwrap())
    }

    fn start(&self, app: &mut Application) -> String {
        let Response::CreateConversation(created) = app
            .execute_command(
                Command::CreateConversation {
                    runtime_id: RUNTIME.into(),
                    cwd: Some(self.root.path().to_str().unwrap().into()),
                    temporary: false,
                    project: None,
                    selection: None,
                },
                false,
                &self.view,
            )
            .unwrap()
        else {
            panic!("expected create conversation response");
        };
        let id = created.snapshot.unwrap().conversation.id;
        let Response::SendTurn(sent) = self.send(app, &id).unwrap() else {
            panic!("expected send response");
        };
        assert_eq!(sent.snapshot.unwrap().conversation.id, id);
        id
    }

    fn send(&self, app: &mut Application, id: &str) -> Result<Response, crate::Failure> {
        app.execute_command(Self::send_command(id), false, &self.view)
    }

    fn send_command(id: &str) -> Command {
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: RUNTIME.into(),
            conversation_id: id.into(),
            target_runtime_id: RUNTIME.into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "guest request".into(),
                effort: None,
                permission_mode: None,
                attachments: vec![],
            },
        }
    }

    fn wire(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("wire"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn child_running(&self) -> bool {
        let pid = self.root.read("child-pid");
        let status = velune_process::command("ps")
            .args(["-p", &pid, "-o", "stat="])
            .output()
            .unwrap();
        status.status.success()
            && !String::from_utf8_lossy(&status.stdout)
                .trim()
                .starts_with('Z')
    }
}

fn poll_tab(
    service: &ApplicationService,
    view: &ClientViewId,
    id: &str,
    cursor: &mut TranscriptCursor,
) -> Option<DeliveredSnapshot> {
    let response = service.execute(
        view.clone(),
        Command::ReadSnapshotUpdate {
            runtime_id: RUNTIME.into(),
            conversation_id: id.into(),
            since: *cursor,
        },
    );
    match response {
        Ok(Response::ReadSnapshotUpdate(SnapshotUpdate::Changed { snapshot })) => {
            assert_eq!(snapshot.conversation.id, id);
            assert_eq!(snapshot.context_runtime_id, RUNTIME);
            *cursor = snapshot.cursor;
            Some(snapshot)
        }
        Ok(Response::ReadSnapshotUpdate(SnapshotUpdate::Unchanged)) => None,
        Err(error) => panic!("snapshot poll lost the existing tab: {error:?}"),
        Ok(_) => panic!("snapshot poll did not address the existing tab"),
    }
}

#[test]
fn cage_inline_image_is_readable_from_the_live_transcript() {
    use velune_application_api::DeliveredImageSource;

    let fixture = Fixture::new();
    fixture.touch("finish-when-released");
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    app.close().unwrap();
    drop(app);

    let service = ApplicationService::open(fixture.options()).unwrap();
    let execute = |command| service.execute(fixture.view.clone(), command).unwrap();
    let Response::CreateConversation(created) = execute(Command::CreateConversation {
        runtime_id: RUNTIME.into(),
        cwd: Some(fixture.path("")),
        temporary: false,
        project: None,
        selection: None,
    }) else {
        panic!("expected created conversation");
    };
    let id = created.snapshot.unwrap().conversation.id;
    let bytes = b"\x89PNG\r\n\x1a\nsynthetic";
    let image = fixture.root.write("controller/photo.png", bytes);
    let mut send = Fixture::send_command(&id);
    let Command::SendTurn { turn, .. } = &mut send else {
        unreachable!("fixture send command");
    };
    turn.attachments.push(image.to_str().unwrap().into());
    let Response::SendTurn(sent) = execute(send) else {
        panic!("expected send response");
    };
    let snapshot = sent.snapshot.unwrap();
    fixture.touch("release");
    let (message, index, path) = snapshot
        .messages
        .iter()
        .find_map(|message| {
            message
                .blocks
                .iter()
                .enumerate()
                .find_map(|(index, block)| match block {
                    DeliveredBlock::Image {
                        source: DeliveredImageSource::Path { path },
                        ..
                    } => Some((message, index, Path::new(path))),
                    _ => None,
                })
        })
        .expect("the live image points to a file");
    assert!(path.starts_with(fixture.root.join("guest-resources/agent-files")));
    let Response::ReadAttachment(read) = execute(Command::ReadAttachment {
        runtime_id: RUNTIME.into(),
        conversation_id: id,
        message_id: message.id.clone(),
        block_index: index as u32,
        message_stamp: Some(message.stamp),
        range: None,
    }) else {
        panic!("expected delivered attachment");
    };
    assert_eq!(read.bytes, bytes);
    wait_until(|| fixture.root.join("completed").exists());
    service.close(false).unwrap();
}

#[track_caller]
fn wait_until(probe: impl FnMut() -> bool) {
    assert!(
        velune_test_support::wait_until(Duration::from_secs(10), probe),
        "synthetic guest did not progress"
    );
}

fn wait_for_approval(fixture: &Fixture, app: &mut Application, id: &str) -> DeliveredSnapshot {
    let mut found = None;
    wait_until(|| {
        app.runtime.drain_sessions().unwrap();
        let snapshot = match fixture.read(app, id) {
            Ok(snapshot) => snapshot,
            Err(error) if error.code == "detached_turn_reconnect" => return false,
            Err(error) => panic!("could not open synthetic conversation: {error:?}"),
        };
        if snapshot.pending_interactions.is_empty() {
            return false;
        }
        found = Some(snapshot);
        true
    });
    found.unwrap()
}

#[test]
fn detached_shutdown_reopens_a_turn_completed_while_app_was_closed() {
    let fixture = Fixture::new();
    fixture.touch("finish-when-released");
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    let id = fixture.start(&mut app);
    wait_until(|| {
        app.runtime.drain_sessions().unwrap();
        app.shutdown_impact().detaching_work_count == 1
    });
    app.close().unwrap();
    drop(app);

    fixture.touch("release");
    wait_until(|| fixture.root.join("completed").exists() && !fixture.child_running());
    let mut app = fixture.open();
    wait_until(|| {
        app.runtime.drain_sessions().unwrap();
        fixture.read(&mut app, &id).is_ok_and(|snapshot| {
            snapshot.run_state == RunState::Idle
                && snapshot.conversation.id == id
                && snapshot.messages.iter().flat_map(|message| &message.blocks).any(
                    |block| matches!(block, DeliveredBlock::Text { text } if text == "guest result"),
                )
        })
    });
    assert_eq!(fixture.wire(), ["user"]);
    fs::remove_file(fixture.root.join("finish-when-released")).unwrap();
    assert!(matches!(
        fixture.send(&mut app, &id).unwrap(),
        Response::SendTurn(_)
    ));
    wait_for_approval(&fixture, &mut app, &id);
    app.close().unwrap();
    drop(app);

    let service = crate::ApplicationService::open(fixture.options()).unwrap();
    let Response::OpenConversation(reopened) = service
        .execute(
            fixture.view.clone(),
            Command::OpenConversation {
                runtime_id: RUNTIME.into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("expected reopened conversation");
    };
    let snapshot = reopened.snapshot.unwrap();
    assert_eq!(snapshot.run_state, RunState::Running);
    assert_eq!(snapshot.pending_interactions.len(), 1);
    assert!(snapshot.actions.can_cancel);
    service
        .execute(
            fixture.view.clone(),
            Command::Cancel {
                runtime_id: RUNTIME.into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap();
    // The interrupt goes out first; the turn settles when the process answers or is gone.
    let registry_path = fixture.root.join("app/detached-turns.json");
    wait_until(|| {
        let _ = service.execute(
            fixture.view.clone(),
            Command::ReadSnapshot {
                runtime_id: RUNTIME.into(),
                conversation_id: id.clone(),
            },
        );
        !fixture.child_running()
            && fs::read(&registry_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|registry| registry == serde_json::json!({}))
    });
    assert_eq!(fixture.wire(), ["user", "user", "interrupt"]);
    service.close(false).unwrap();
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.root.join("app/detached-turns.json")).unwrap())
            .unwrap();
    assert_eq!(registry, serde_json::json!({}));
}

fn assert_host_stops(fixture: &Fixture, app: &mut Application) {
    assert_eq!(
        ShutdownImpact {
            affected_work: Vec::new(),
            ..app.shutdown_impact()
        },
        ShutdownImpact {
            stopping_work_count: 1,
            ..Default::default()
        }
    );
    assert!(matches!(app.close(), Err(RuntimeError::Busy(_))));
    assert!(fixture.child_running());
    app.close_stopping_work().unwrap();
    wait_until(|| !fixture.child_running());
}

#[test]
fn detached_shutdown_stops_claude_with_host_mcp() {
    let fixture = Fixture::new();
    let mut app = fixture.open();
    fixture.configure(&mut app, true);
    let id = fixture.start(&mut app);
    wait_for_approval(&fixture, &mut app, &id);
    assert!(app.runtime.session.gateway().is_none());
    let wire = fixture.wire();
    assert!(wire.iter().any(|entry| entry == "mcp"));
    assert_eq!(wire.iter().filter(|entry| *entry == "user").count(), 1);
    assert_host_stops(&fixture, &mut app);
}

#[test]
fn detached_shutdown_stops_claude_with_managed_gateway_alone() {
    use execution::gateway_execution_tests::{provider, save};

    let fixture = Fixture::new();
    let mut app = fixture.open();
    fixture.configure(&mut app, true);
    let core = &mut app.runtime;
    let mut draft = provider("synthetic", "http://127.0.0.1:9/v1");
    draft.protocol = Protocol::Messages;
    save(core, draft, "synthetic");
    let runtime = core
        .resolve_runtime_address(RUNTIME)
        .configured_instance()
        .unwrap()
        .clone();
    let capture = core.capture_session_execution(&runtime).unwrap();
    let context = core.prepare_execution_context(&runtime).unwrap();
    let gateway = core
        .gateway_launch(
            &runtime,
            core.gateways
                .iter()
                .find(|gateway| gateway.id == "default")
                .unwrap()
                .clone(),
            core.native_aliases(&runtime, "synthetic").unwrap(),
            None,
        )
        .start()
        .unwrap();
    let injection = CoreRuntime::native_injection(&runtime, &gateway, "synthetic").unwrap();
    let config = CoreRuntime::native_config_at(&runtime, context, Some(injection)).unwrap();
    let mut native = NativeSession::connect(config).unwrap();
    native.create(Some(fixture.root.path()), RUNTIME).unwrap();
    native
        .send(&velune_agent_runtime::TurnInput {
            text: "guest request".into(),
            effort: None,
            permission_mode: None,
            images: vec![],
        })
        .unwrap();
    wait_until(|| {
        native.poll().unwrap();
        native.has_pending_requests()
    });
    assert!(!native.survives_host_exit());
    assert_eq!(fixture.wire(), ["user"]);
    core.session.install_execution(
        ActiveState::Native(Box::new(native)),
        execution::SessionExecution::managed(runtime, gateway).with_capture(capture),
    );
    assert_host_stops(&fixture, &mut app);
}

#[test]
fn detached_reattach_preserves_launched_effort() {
    let fixture = Fixture::new();
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    let Response::CreateConversation(created) = app
        .execute_command(
            Command::CreateConversation {
                runtime_id: RUNTIME.into(),
                cwd: Some(fixture.root.path().to_str().unwrap().into()),
                temporary: false,
                project: None,
                selection: None,
            },
            false,
            &fixture.view,
        )
        .unwrap()
    else {
        panic!("expected create conversation response");
    };
    let id = created.snapshot.unwrap().conversation.id;
    app.execute_command(
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: RUNTIME.into(),
            conversation_id: id.clone(),
            target_runtime_id: RUNTIME.into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "guest request".into(),
                effort: Some("high".into()),
                permission_mode: None,
                attachments: vec![],
            },
        },
        false,
        &fixture.view,
    )
    .unwrap();
    wait_for_approval(&fixture, &mut app, &id);
    app.close().unwrap();
    drop(app);

    let mut app = fixture.open();
    let resumed = wait_for_approval(&fixture, &mut app, &id);
    let launched = match &app.runtime.session.active_state {
        ActiveState::Native(native) => native.claude_launched_effort().map(str::to_owned),
        _ => None,
    };
    assert_eq!(launched.as_deref(), Some("high"));

    app.execute_command(
        Command::ReplyRuntimeInteraction {
            runtime_id: RUNTIME.into(),
            conversation_id: id.clone(),
            interaction_id: resumed.pending_interactions[0].id.clone(),
            reply: RuntimeInteractionReply::Decision {
                option_id: "allow".into(),
            },
        },
        false,
        &fixture.view,
    )
    .unwrap();
    wait_until(|| {
        app.runtime.drain_sessions().unwrap();
        fixture.root.join("completed").exists()
    });
    app.close().unwrap();
}
