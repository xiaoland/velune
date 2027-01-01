use super::*;

mod interrupts;
mod terminal;

#[cfg(unix)]
struct CommandFixture {
    root: PathBuf,
    session: NativeSession,
}
#[cfg(unix)]
impl CommandFixture {
    fn new(mode: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "velune-codex-commands-{:x}",
            u64::from_le_bytes(nonce)
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("mode"), mode).unwrap();
        let binary = root.join("codex");
        std::fs::write(&binary, r#"#!/usr/bin/python3
import json, os, pathlib, select, sys, time
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0'); sys.exit(0)
def emit(method, params):
    print(json.dumps({'method':method,'params':params}), flush=True)
def ack(request, result):
    print(json.dumps({'id':request['id'],'result':result}), flush=True)
def approval(id):
    print(json.dumps({'id':id,'method':'item/commandExecution/requestApproval','params':{'threadId':'thread','turnId':'turn','command':'true','availableDecisions':['accept','decline']}}), flush=True)
held = None
held_child = None
replies = set()
ended = False
mode = (root / 'mode').read_text()
active_terminals = {'11': 'shell-a', '12': 'shell-b'} if mode.startswith('background-terminals') else {}
list_queries = 0
parent_finished = False
late_terminal = None
child_stage = 0
buffer = ''
while True:
    if mode == 'spawn-before-active':
        if child_stage == 1 and (root / 'start-child').exists():
            child_stage = 2
            emit('thread/status/changed', {'threadId':'new-child','status':{'type':'active','activeFlags':[]}})
            emit('turn/started', {'threadId':'new-child','turn':{'id':'new-child-turn'}})
        if child_stage == 2 and (root / 'finish-child').exists():
            child_stage = 3
            emit('turn/completed', {'threadId':'new-child','turn':{'id':'new-child-turn','status':'completed'}})
    if late_terminal and (root / 'finish-terminal').exists():
        emit('item/completed', {'threadId':'thread','turnId':'turn','item':{'id':late_terminal,'type':'commandExecution','source':'unifiedExecStartup','processId':'11','status':'failed','exitCode':137}})
        late_terminal = None
    if held and (root / 'release').exists():
        ack(held, {'turn':{'id':'turn'}}); held = None
    if '\n' not in buffer:
        ready, _, _ = select.select([sys.stdin], [], [], 0.005)
        if not ready: continue
        chunk = os.read(0, 65536)
        if not chunk: break
        buffer += chunk.decode()
        if '\n' not in buffer: continue
    line, buffer = buffer.split('\n', 1)
    request = json.loads(line)
    with (root / 'wire').open('a') as log: log.write(json.dumps(request) + '\n')
    method = request.get('method')
    if method == 'initialize': ack(request, {})
    elif method == 'config/read': ack(request, {'config':{'model_provider':'openai','model':'synthetic'}})
    elif method == 'thread/start':
        ack(request, {'thread':{'id':'thread','name':'Synthetic','createdAt':12}})
        if (root / 'mode').read_text().startswith('children-'):
            for child in ('child-a', 'child-b'):
                emit('thread/started', {'thread':{'id':child,'parentThreadId':'thread'}})
                emit('thread/status/changed', {'threadId':child,'status':{'type':'active','activeFlags':[]}})
                emit('turn/started', {'threadId':child,'turn':{'id':'turn-' + child}})
        if mode == 'child-without-turn':
            emit('thread/started', {'thread':{'id':'child','parentThreadId':'thread'}})
            emit('thread/status/changed', {'threadId':'child','status':{'type':'active','activeFlags':[]}})
        if (root / 'mode').read_text() == 'block-input':
            emit('thread/started', {'thread':{'id':'child','parentThreadId':'thread'}})
            emit('thread/status/changed', {'threadId':'child','status':{'type':'active','activeFlags':[]}})
            deadline = time.monotonic() + 8
            unknown_sent = False
            while not (root / 'release-stdin').exists():
                if (root / 'send-enqueued').exists() and not unknown_sent:
                    unknown_sent = True
                    print(json.dumps({'id':'unsupported','method':'synthetic/unsupported','params':{'threadId':'thread'}}), flush=True)
                if time.monotonic() >= deadline: sys.exit(2)
                time.sleep(0.005)
    elif method == 'thread/resume': ack(request, {'thread':{'id':request['params']['threadId']}})
    elif method == 'turn/start':
        mode = (root / 'mode').read_text()
        if mode == 'reject':
            print(json.dumps({'id':request['id'],'error':{'code':-32600,'message':'explicit reject'}}), flush=True)
        elif mode == 'missing-compat-ack': ack(request, {}); sys.exit(0)
        elif mode == 'disconnect': sys.exit(0)
        elif mode == 'accept-disconnect':
            ack(request, {'turn':{'id':'accepted'}}); sys.exit(0)
        elif mode in ('hold', 'children-deadline'): held = request
        elif mode.startswith('background-terminals'):
            ack(request, {'turn':{'id':'turn'}})
            emit('turn/started', {'threadId':'thread','turn':{'id':'turn'}})
            emit('item/started', {'threadId':'thread','turnId':'turn','item':{'id':'shell-a','type':'commandExecution','source':'unifiedExecStartup','processId':'11','command':'shell-a','status':'inProgress'}})
            emit('turn/completed', {'threadId':'thread','turn':{'id':'turn','status':'completed'}})
        elif mode in ('parent-no-terminal', 'parent-read-fails', 'parent-normal'):
            ack(request, {'turn':{'id':'turn'}})
            emit('thread/status/changed', {'threadId':'thread','status':{'type':'active','activeFlags':[]}})
            emit('turn/started', {'threadId':'thread','turn':{'id':'turn'}})
            emit('item/completed', {'threadId':'thread','turnId':'turn','item':{'id':'test-user','type':'userMessage','content':request['params']['input']}})
            if mode == 'parent-no-terminal':
                parent_finished = True
                emit('thread/status/changed', {'threadId':'thread','status':{'type':'idle'}})
            elif mode == 'parent-read-fails':
                emit('turn/started', {'threadId':'thread','turn':{'id':'another-turn'}})
        elif mode == 'spawn-before-active':
            child_stage = 1
            ack(request, {'turn':{'id':'turn'}})
            emit('item/completed', {'threadId':'thread','turnId':'turn','item':{
                'type':'collabAgentToolCall','id':'spawn','tool':'spawnAgent','senderThreadId':'thread','status':'completed',
                'receiverThreadIds':['new-child'],'agentsStates':{'new-child':{'status':'pendingInit'}}}})
            emit('item/started', {'threadId':'thread','turnId':'turn','item':{
                'type':'collabAgentToolCall','id':'failed-spawn','tool':'spawnAgent','senderThreadId':'thread','status':'inProgress',
                'receiverThreadIds':['failed-child'],'agentsStates':{'failed-child':{'status':'pendingInit'}}}})
            emit('item/completed', {'threadId':'thread','turnId':'turn','item':{
                'type':'collabAgentToolCall','id':'failed-spawn','tool':'spawnAgent','senderThreadId':'thread','status':'failed'}})
            emit('thread/status/changed', {'threadId':'new-child','status':{'type':'idle'}})
            emit('turn/completed', {'threadId':'thread','turn':{'id':'turn','status':'completed'}})
        elif mode == 'resume':
            ack(request, {'turn':{'id':'resumed'}})
            emit('turn/completed', {'threadId':'thread','turn':{'id':'resumed','status':'completed'}})
        else:
            held = request
            emit('item/completed', {'threadId':'thread','turnId':'turn','item':{'id':'user','type':'userMessage','content':request['params']['input']}})
            emit('turn/started', {'threadId':'thread','turn':{'id':'turn'}})
            emit('item/started', {'threadId':'thread','turnId':'turn','item':{'id':'assistant','type':'agentMessage','text':'early output'}})
            approval('approval-a'); approval('approval-b')
            emit('thread/started', {'thread':{'id':'child','parentThreadId':'thread'}})
            emit('thread/status/changed', {'threadId':'child','status':{'type':'active','activeFlags':[]}})
    elif method == 'thread/read':
        thread = request['params']['threadId']
        if mode == 'parent-read-fails':
            print(json.dumps({'id':request['id'],'error':{'code':-32000,'message':'synthetic thread read failure'}}), flush=True)
        elif parent_finished:
            ack(request, {'thread':{'id':thread,'status':{'type':'idle'},'turns':[{'id':'turn','status':'completed'}]}})
        else:
            ack(request, {'thread':{'id':thread,'status':{'type':'active','activeFlags':[]}}})
    elif method == 'thread/backgroundTerminals/list':
        assert request['params']['threadId'] == 'thread'
        list_queries += 1
        if mode == 'background-terminals-first-list-fails' and list_queries == 1:
            print(json.dumps({'id':request['id'],'error':{'code':-32000,'message':'temporary list failure'}}), flush=True)
            continue
        refreshed = (root / 'refresh-terminal').exists()
        ack(request, {'data':[{'itemId':i,'processId':p,'command':i+' updated' if refreshed else i} for p,i in active_terminals.items()], 'nextCursor':None})
    elif method == 'thread/backgroundTerminals/terminate':
        assert request['params']['threadId'] == 'thread'
        late_terminal = active_terminals.pop(request['params']['processId'], None)
        ack(request, {'terminated':late_terminal is not None})
    elif method == 'turn/interrupt' and mode == 'children-compat-partial':
        if request['params']['threadId'] == 'child-a':
            print(json.dumps({'id':request['id'],'error':{'code':-32600,'message':'child interrupt rejected'}}), flush=True)
        else:
            ack(request, {})
    elif method == 'turn/interrupt' and request['params']['threadId'] == 'child-b':
        mode = (root / 'mode').read_text()
        if mode == 'children-disconnect': sys.exit(0)
        held_child = request
        print(json.dumps({'id':'child-approval','method':'item/commandExecution/requestApproval','params':{'threadId':'child-b','turnId':'turn-child-b','command':'true','availableDecisions':['accept']}}), flush=True)
    elif method == 'turn/interrupt' and (root / 'mode').read_text() == 'cancel-reject':
        print(json.dumps({'id':request['id'],'error':{'code':-32600,'message':'interrupt rejected'}}), flush=True)
        emit('item/agentMessage/delta', {'threadId':'thread','turnId':'turn','itemId':'assistant','delta':' still running'})
    elif method in ('turn/steer', 'turn/interrupt'): ack(request, {})
    elif method is None:
        if request['id'] == 'child-approval' and held_child:
            if (root / 'mode').read_text() == 'children-reject':
                print(json.dumps({'id':held_child['id'],'error':{'code':-32600,'message':'child interrupt rejected'}}), flush=True)
                held_child = None
            elif (root / 'mode').read_text() != 'children-hold':
                ack(held_child, {}); held_child = None
        replies.add(request['id'])
        if {'approval-a', 'approval-b'} <= replies and not ended:
            ended = True
            emit('turn/completed', {'threadId':'thread','turn':{'id':'turn','status':'completed'}})
            approval('approval-after-terminal')
"#).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let session = NativeSession::connect(NativeConfig {
            execution: crate::execution::ExecutionTarget::Local,
            environment_settings: Default::default(),
            os_home: Some(root.clone()),
            kind: NativeKind::Codex166,
            binary,
            node_binary: None,
            agent_dir: root.clone(),
            resources_directory: root.clone(),
            projection_directory: root.clone(),
            gateway: None,
            auto_compaction: None,
            mcp_servers: vec![],
            session_agents: vec![],
            session_resources: Default::default(),
        })
        .unwrap();
        Self { root, session }
    }
    fn input(text: &str) -> crate::TurnInput {
        crate::TurnInput {
            text: text.into(),
            effort: None,
            permission_mode: None,
            images: vec![],
        }
    }
    fn enqueue(&mut self, command: CodexCommand) -> Retained<CodexOperationTicket> {
        self.session
            .enqueue_codex_command(
                command,
                std::time::Instant::now() + std::time::Duration::from_secs(4),
            )
            .unwrap()
    }
    fn poll_until(&mut self, condition: impl Fn(&NativeSession) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !condition(&self.session) {
            assert!(
                std::time::Instant::now() < deadline,
                "condition did not settle"
            );
            self.session.poll().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    fn start(&mut self) {
        let opened = self.session.create(Some(&self.root), "codex").unwrap();
        assert_eq!(opened.conversation.id, "codex:thread");
        assert_eq!(opened.conversation.created_at_unix_ms, Some(12_000));
    }
    fn wait_for_child_turns(&mut self) {
        self.poll_until(|session| {
            [("child-a", "turn-child-a"), ("child-b", "turn-child-b")]
                .iter()
                .all(|(child, turn)| {
                    session
                        .codex
                        .activity
                        .threads
                        .get(*child)
                        .and_then(|entry| entry.turn())
                        == Some(*turn)
                })
        });
    }
    fn wire(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("wire"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#[cfg(unix)]
impl Drop for CommandFixture {
    fn drop(&mut self) {
        self.session.shutdown().unwrap();
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

mod compaction;

#[cfg(unix)]
#[test]
fn native_creation_carries_selection_and_a_changed_gateway_blocks_unprepared_sends() {
    let mut f = CommandFixture::new("hold");
    f.session
        .select_native_model(Retained::from_parts(
            (Some("openai".into()), "selected-model".into()),
            Default::default(),
        ))
        .unwrap();
    f.start();
    assert!(!f.session.restart_needed());
    let wire = f.wire();
    let start = wire.iter().find(|r| r["method"] == "thread/start").unwrap();
    assert_eq!(start["params"]["model"], "selected-model");
    assert_eq!(start["params"]["modelProvider"], "openai");
    let mut changed = CommandFixture::new("hold");
    changed
        .session
        .select_model(GatewayInjection {
            endpoint: "http://127.0.0.1:9/v1".into(),
            token: "synthetic-not-used".into(),
            model_alias: "synthetic".into(),
            protocol: "openai-responses".into(),
            context_window: None,
            max_output_tokens: None,
            reasoning_levels: None,
        })
        .unwrap();
    assert!(matches!(
        changed.session.enqueue_codex_command(
            CodexCommand::Send(CommandFixture::input("held")),
            std::time::Instant::now() + std::time::Duration::from_secs(1)
        ),
        Err(CodexAdmissionError::NeedsPreparation)
    ));
    assert!(
        !changed
            .wire()
            .iter()
            .any(|r| matches!(r["method"].as_str(), Some("thread/start" | "turn/start")))
    );
}

#[cfg(unix)]
#[test]
fn codex_commands_admission_and_poll_do_not_wait_for_blocked_stdin() {
    let mut f = CommandFixture::new("block-input");
    f.start();
    let ticket = f.enqueue(CodexCommand::Send(CommandFixture::input(
        &"x".repeat(2 * 1024 * 1024),
    )));
    f.poll_until(|s| !s.work().unwrap().is_empty());
    for _ in 0..3 {
        f.session.poll().unwrap();
    }
    assert!(f.session.take_codex_receipt().is_none());
    assert!(f.session.has_pending_metadata());
    assert!(
        !f.session.turn_running(),
        "local admission is not native acceptance"
    );
    assert_eq!(
        f.wire()
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        0,
        "a real oversized stdin frame must remain blocked before gate release"
    );
    std::fs::write(f.root.join("mode"), "resume").unwrap();
    std::fs::write(f.root.join("release-stdin"), []).unwrap();
    f.poll_until(|s| !s.codex.commands.pending());
    assert_eq!(f.session.take_codex_receipt().unwrap().ticket, *ticket);
    assert_eq!(
        f.wire()
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn codex_commands_service_approvals_output_steer_cancel_and_terminal_before_send_ack() {
    let mut f = CommandFixture::new("gated");
    f.start();
    let send = f.enqueue(CodexCommand::Send(CommandFixture::input("once")));
    f.poll_until(|s| s.interactions.len() == 2 && s.snapshot().unwrap().messages.len() == 2);
    assert!(f.session.take_codex_receipt().is_none());
    assert_eq!(f.session.turn_id.as_deref(), Some("turn"));
    assert_eq!(f.session.work().unwrap().len(), 1);
    let steer = f.enqueue(CodexCommand::Steer(CommandFixture::input("steer once")));
    let cancel = f.enqueue(CodexCommand::Cancel);
    f.poll_until(|s| s.codex.commands.receipts.len() == 2);
    assert!(
        f.session.turn_running(),
        "interrupt acceptance must not fabricate turn completion"
    );
    let receipts: Vec<_> = std::iter::from_fn(|| f.session.take_codex_receipt()).collect();
    assert!(
        receipts
            .iter()
            .any(|r| r.ticket == *steer && matches!(r.delivery, CodexDelivery::Accepted { .. }))
    );
    assert!(
        receipts
            .iter()
            .any(|r| r.ticket == *cancel && matches!(r.delivery, CodexDelivery::Accepted { .. }))
    );
    let interactions: Vec<_> = f.session.interactions.keys().cloned().collect();
    for id in interactions {
        f.enqueue(CodexCommand::Reply {
            interaction_id: id,
            reply: RuntimeInteractionReply::Decision {
                option_id: "accept".into(),
            },
        });
    }
    f.poll_until(|s| !s.turn_running() && s.interactions.len() == 1);
    assert!(f.session.codex.commands.starting_turn());
    assert_eq!(
        f.session.work().unwrap().len(),
        1,
        "parent terminal does not release background work"
    );
    let id = f.session.interactions.keys().next().unwrap().clone();
    f.enqueue(CodexCommand::Reply {
        interaction_id: id.clone(),
        reply: RuntimeInteractionReply::Decision {
            option_id: "accept".into(),
        },
    });
    assert!(
        f.session
            .enqueue_codex_command(
                CodexCommand::Reply {
                    interaction_id: id,
                    reply: RuntimeInteractionReply::Decision {
                        option_id: "accept".into()
                    },
                },
                std::time::Instant::now() + std::time::Duration::from_secs(1)
            )
            .is_err(),
        "do not duplicate a pending reply"
    );
    f.poll_until(|s| s.interactions.is_empty());
    let replies: Vec<_> = std::iter::from_fn(|| f.session.take_codex_receipt()).collect();
    assert_eq!(replies.len(), 3);
    assert!(
        replies
            .iter()
            .all(|r| matches!(r.delivery, CodexDelivery::Written))
    );
    std::fs::write(f.root.join("release"), []).unwrap();
    f.poll_until(|s| !s.codex.commands.pending());
    let receipt = f.session.take_codex_receipt().unwrap();
    assert_eq!(receipt.ticket, *send);
    assert!(
        matches!(receipt.delivery, CodexDelivery::Accepted { turn_id: Some(ref id), .. } if id == "turn")
    );
    assert!(
        !f.session.turn_running(),
        "late ack must not revive a completed turn"
    );
    assert!(f.session.turn_id.is_none());
    assert_eq!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["user", "assistant"]
    );
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .executions
            .current
            .as_ref()
            .unwrap()
            .ended
    );
    std::fs::write(f.root.join("mode"), "resume").unwrap();
    let resume = f.enqueue(CodexCommand::Resume {
        effort: Some("high".into()),
        permission_mode: None,
    });
    f.poll_until(|s| !s.codex.commands.pending());
    assert_eq!(f.session.take_codex_receipt().unwrap().ticket, *resume);
    let wire = f.wire();
    let turns: Vec<_> = wire
        .iter()
        .filter(|r| r["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["params"]["input"][0]["text"], "once");
    assert_eq!(turns[1]["params"]["input"], json!([]));
    assert_eq!(turns[1]["params"]["effort"], "high");
    for id in ["approval-a", "approval-b", "approval-after-terminal"] {
        assert_eq!(
            wire.iter()
                .filter(|r| r.get("method").is_none() && r["id"] == id)
                .count(),
            1
        );
    }
}

#[cfg(unix)]
#[test]
fn codex_commands_distinguish_native_reject_disconnect_timeout_without_replay() {
    for mode in ["reject", "disconnect", "hold"] {
        let mut f = CommandFixture::new(mode);
        f.start();
        f.session.snapshot.as_mut().unwrap().follow_up.can_resume = true;
        let ticket = f
            .session
            .enqueue_codex_command(
                CodexCommand::Send(CommandFixture::input("once")),
                std::time::Instant::now() + std::time::Duration::from_millis(250),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while f.session.codex.commands.receipts.is_empty() {
            assert!(std::time::Instant::now() < deadline);
            let _ = f.session.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let receipt = f.session.take_codex_receipt().unwrap();
        assert_eq!(receipt.ticket, *ticket);
        if mode == "reject" {
            assert!(
                matches!(&receipt.delivery, CodexDelivery::Rejected { error } if error["code"] == -32600)
            );
            assert!(!f.session.failed);
            assert!(
                f.session.snapshot().unwrap().follow_up.can_resume,
                "native rejection must not consume the previous resumable context"
            );
            assert!(f.session.snapshot().unwrap().executions.current.is_none());
        } else {
            assert!(matches!(
                receipt.delivery,
                CodexDelivery::Indeterminate { .. }
            ));
            assert!(f.session.failed);
            assert!(
                !f.session.process_ended,
                "deadline/failure is not process cleanup"
            );
            assert!(matches!(
                f.session.enqueue_codex_command(
                    CodexCommand::Send(CommandFixture::input("never replay")),
                    std::time::Instant::now() + std::time::Duration::from_secs(1)
                ),
                Err(CodexAdmissionError::NeedsPreparation)
            ));
        }
        if mode == "hold" {
            std::fs::write(f.root.join("release"), []).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
            f.session.poll().unwrap();
            assert!(f.session.turn_id.is_none());
            assert!(
                f.session.take_codex_receipt().is_none(),
                "late response cannot replace indeterminate"
            );
        }
        assert_eq!(
            f.wire()
                .iter()
                .filter(|r| r["method"] == "turn/start")
                .count(),
            1
        );
    }
}

#[cfg(unix)]
#[test]
fn codex_commands_old_connection_late_ack_cannot_install_in_replacement_generation() {
    let mut f = CommandFixture::new("hold");
    f.start();
    let old = f.enqueue(CodexCommand::Send(CommandFixture::input("old once")));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !f.wire().iter().any(|r| r["method"] == "turn/start") {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut retired = NativeSession::connect(f.session.config.clone()).unwrap();
    f.session.codex.commands.next_generation().unwrap();
    std::mem::swap(&mut f.session.rpc, &mut retired.rpc);
    f.session.rpc.defer_cleanup();
    f.session.settle(RunState::Idle);
    f.session.codex_capture_provider(None).unwrap();
    f.session
        .rpc
        .request("thread/resume", &json!({"threadId":"thread"}))
        .unwrap();
    std::fs::write(f.root.join("mode"), "resume").unwrap();
    let new = f.enqueue(CodexCommand::Send(CommandFixture::input("new once")));
    assert_eq!(
        old.request_id, new.request_id,
        "exercise reused wire ids across connections"
    );
    assert_ne!(old.generation, new.generation);
    std::fs::write(f.root.join("release"), []).unwrap();
    let mut late = false;
    while !late {
        assert!(std::time::Instant::now() < deadline);
        late = retired
            .rpc
            .poll()
            .unwrap()
            .iter()
            .any(|r| r["id"] == old.request_id && r["result"]["turn"]["id"] == "turn");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    f.poll_until(|s| !s.codex.commands.pending());
    let receipt = f.session.take_codex_receipt().unwrap();
    assert_eq!(receipt.ticket, *old);
    assert!(matches!(
        receipt.delivery,
        CodexDelivery::Indeterminate { .. }
    ));
    let receipt = f.session.take_codex_receipt().unwrap();
    assert_eq!(receipt.ticket, *new);
    assert!(
        matches!(&receipt.delivery, CodexDelivery::Accepted { turn_id: Some(id), .. } if id == "resumed")
    );
    assert!(f.session.turn_id.is_none());
    retired.shutdown().unwrap();
    assert_eq!(
        f.wire()
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        2
    );
}

#[cfg(unix)]
#[test]
fn codex_commands_accepted_delivery_survives_following_metadata_transport_failure() {
    let mut f = CommandFixture::new("accept-disconnect");
    f.start();
    f.session.codex.title.eligible = true;
    let ticket = f.enqueue(CodexCommand::Send(CommandFixture::input("accepted once")));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !f.session.failed {
        assert!(std::time::Instant::now() < deadline);
        let _ = f.session.poll();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let receipt = f.session.take_codex_receipt().unwrap();
    assert_eq!(receipt.ticket, *ticket);
    assert!(
        matches!(&receipt.delivery, CodexDelivery::Accepted { turn_id: Some(id), .. } if id == "accepted")
    );
    assert!(f.session.take_codex_receipt().is_none());
    assert!(!f.session.process_ended);
    assert_eq!(
        f.wire()
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn codex_commands_bound_unconsumed_results_and_check_sequences() {
    let mut f = CommandFixture::new("reject");
    f.start();
    for _ in 0..COMMAND_CAPACITY - REPLY_RESERVE {
        f.enqueue(CodexCommand::Send(CommandFixture::input("rejected once")));
        f.poll_until(|s| !s.codex.commands.pending());
    }
    assert_eq!(
        f.session.codex.commands.receipts.len(),
        COMMAND_CAPACITY - REPLY_RESERVE
    );
    assert!(
        matches!(f.session.enqueue_codex_command(CodexCommand::Send(CommandFixture::input("not dispatched")),
            std::time::Instant::now() + std::time::Duration::from_secs(1)), Err(CodexAdmissionError::Rejected(error)) if error.code() == "queue_full")
    );
    for index in 0..REPLY_RESERVE + 1 {
        f.session
            .codex_handle_record(json!({"id":format!("reserved-{index}"),
            "method":"item/commandExecution/requestApproval", "params":{
                "threadId":"thread", "command":"true", "availableDecisions":["accept"]
            }}))
            .unwrap();
    }
    let ids: Vec<_> = f.session.interactions.keys().cloned().collect();
    for id in &ids[..REPLY_RESERVE] {
        f.enqueue(CodexCommand::Reply {
            interaction_id: id.clone(),
            reply: RuntimeInteractionReply::Decision {
                option_id: "accept".into(),
            },
        });
    }
    assert!(
        matches!(f.session.enqueue_codex_command(CodexCommand::Reply {
            interaction_id: ids[REPLY_RESERVE].clone(),
            reply: RuntimeInteractionReply::Decision { option_id: "accept".into() },
        }, std::time::Instant::now() + std::time::Duration::from_secs(1)),
            Err(CodexAdmissionError::Rejected(error)) if error.code() == "queue_full")
    );
    f.poll_until(|s| !s.codex.commands.pending());
    assert_eq!(f.session.codex.commands.receipts.len(), COMMAND_CAPACITY);
    for _ in 0..REPLY_RESERVE + 1 {
        f.session.take_codex_receipt().unwrap();
    }
    f.session.codex.commands.next = u64::MAX;
    assert!(
        f.session
            .enqueue_codex_command(
                CodexCommand::Send(CommandFixture::input("not dispatched")),
                std::time::Instant::now() + std::time::Duration::from_secs(1)
            )
            .is_err()
    );
    assert_eq!(
        f.wire()
            .iter()
            .filter(|r| r["method"] == "turn/start")
            .count(),
        COMMAND_CAPACITY - REPLY_RESERVE
    );
}

#[test]
#[cfg(unix)]
fn compatibility_send_with_missing_turn_receipt_is_indeterminate() {
    let mut fixture = CommandFixture::new("missing-compat-ack");
    fixture.start();
    let error = fixture
        .session
        .send(&CommandFixture::input("one send"))
        .unwrap_err();
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|frame| frame["method"] == "turn/start")
            .count(),
        1
    );
    assert_eq!(error.code(), "submission_indeterminate");
}

#[cfg(unix)]
mod collaboration;

#[cfg(unix)]
#[test]
fn codex_options_do_not_disable_search_for_later_http_route_members() {
    let mut fixture = CommandFixture::new("hold");
    fixture.session.config.gateway = Some(GatewayInjection {
        endpoint: "http://127.0.0.1:9/v1".into(),
        token: "synthetic-not-used".into(),
        model_alias: "synthetic".into(),
        protocol: "openai-responses".into(),
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: None,
    });
    let options = fixture.session.codex_options(None);
    let config = &options["config"];
    assert_ne!(config["web_search"], "disabled");
    assert_ne!(config["features"]["standalone_web_search"], false);
}
