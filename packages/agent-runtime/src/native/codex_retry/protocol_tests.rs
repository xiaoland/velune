use super::*;
use std::os::unix::fs::PermissionsExt;

fn recovery_session() -> (std::path::PathBuf, NativeSession) {
    let root = std::env::temp_dir().join(format!(
        "velune-overload-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let binary = root.join("codex");
    std::fs::write(&binary, r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'codex-cli 0.166.0'; exit 0; fi
starts=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$CODEX_HOME/requests.log"
  case "$line" in
    *'"method":"turn/start"'*)
      starts=$((starts + 1))
      printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/{"id":\1,"result":{"turn":{"id":"retry-turn-'"$starts"'"}}}/p' ;;
    *'"id":'*) printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/{"id":\1,"result":{}}/p' ;;
  esac
done
"#).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut session = NativeSession::connect(NativeConfig {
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
    let messages = serde_json::from_value(json!([
            {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"ORIGINAL_PROMPT"}]},
            {"id":"tool","role":"assistant","completed":true,"blocks":[{"kind":"tool","toolID":"call","title":"done","state":"completed","output":"already executed"}]}
        ])).unwrap();
    session.replace_snapshot("synthetic", Some(&root), "codex", messages);
    {
        let snapshot = session.snapshot.as_mut().unwrap();
        snapshot.executions.begin(ExecutionKind::UserTurn, false);
        for message in &snapshot.messages {
            snapshot.executions.attach(&message.id);
        }
    }
    (root, session)
}

fn fail(session: &mut NativeSession, turn: &str, code: &str, native: bool) {
    if session
        .snapshot
        .as_ref()
        .unwrap()
        .executions
        .current
        .as_ref()
        .unwrap()
        .ended
    {
        session
            .snapshot
            .as_mut()
            .unwrap()
            .executions
            .begin(ExecutionKind::UserTurn, true);
        session.codex.retry.phase = Phase::Running;
    }
    session.codex_bind_turn(turn);
    session.running();
    let info: Value = serde_json::from_str(code).unwrap_or_else(|_| json!(code));
    let error = json!({"message":"synthetic capacity","codexErrorInfo":info});
    session
        .codex_handle_record(
            json!({"method":"error","params":{"turnId":turn,"willRetry":native,"error":error}}),
        )
        .unwrap();
    session.codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":turn,"status":"failed","error":error}}})).unwrap();
}

fn retry_views(session: &NativeSession) -> Vec<Option<RuntimeRetry>> {
    session
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            MessageBlock::RuntimeFailure { retry, .. } => Some(retry.clone()),
            _ => None,
        })
        .collect()
}

fn start_waiting_retry(session: &mut NativeSession) {
    if let Phase::Waiting { deadline, .. } = &mut session.codex.retry.phase {
        *deadline = Instant::now();
    }
    session.codex_poll_retry().unwrap();
    for _ in 0..100 {
        session.poll().unwrap();
        if session.turn_id.as_deref() == Some("retry-turn-1") {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("recovery turn did not start");
}

#[test]
fn each_failure_keeps_the_result_of_its_own_recovery_attempt() {
    let (_root, mut session) = recovery_session();
    fail(&mut session, "first", "serverOverloaded", false);
    start_waiting_retry(&mut session);
    assert_eq!(
        retry_views(&session),
        vec![Some(RuntimeRetry::Attempted {
            attempt: 1,
            maximum: MAXIMUM
        })]
    );
    fail(&mut session, "retry-turn-1", "serverOverloaded", false);
    session.codex_poll_retry().unwrap();
    let views = retry_views(&session);
    assert_eq!(views.len(), 2, "{views:?}");
    assert_eq!(
        views[0],
        Some(RuntimeRetry::Attempted {
            attempt: 1,
            maximum: MAXIMUM
        })
    );
    assert!(
        matches!(views[1], Some(RuntimeRetry::Waiting { attempt: 2, .. })),
        "{views:?}"
    );
    session.cancel().unwrap();
    assert_eq!(
        retry_views(&session),
        vec![
            Some(RuntimeRetry::Attempted {
                attempt: 1,
                maximum: MAXIMUM
            }),
            Some(RuntimeRetry::Cancelled),
        ]
    );
}

#[test]
fn recovery_waits_resumes_without_input_and_respects_native_retry_and_stop() {
    let (root, mut session) = recovery_session();
    fail(&mut session, "first", "serverOverloaded", false);
    assert!(session.turn_running());
    assert!(!session.can_steer());
    session.codex_poll_retry().unwrap();
    assert!(
        !std::fs::read_to_string(root.join("requests.log"))
            .unwrap()
            .contains("turn/start")
    );
    if let Phase::Waiting { deadline, .. } = &mut session.codex.retry.phase {
        *deadline = Instant::now();
    }

    session.codex_poll_retry().unwrap();
    for _ in 0..100 {
        session.poll().unwrap();
        if session.turn_id.as_deref() == Some("retry-turn-1") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let requests = std::fs::read_to_string(root.join("requests.log")).unwrap();
    assert!(requests.contains("\"input\":[]"));
    assert!(requests.contains("\"turnTrigger\":\"velune-resume\""));
    assert!(!requests.contains("ORIGINAL_PROMPT"));
    assert_eq!(
        session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .count(),
        1
    );
    session.codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"retry-turn-1","status":"completed"}}})).unwrap();
    let work = session
        .snapshot()
        .unwrap()
        .executions
        .record("user")
        .unwrap();
    assert_eq!(work.outcome, Some(TurnOutcome::Completed));
    assert_eq!(
        work.runs
            .iter()
            .map(|run| (run.native_id.as_str(), run.outcome))
            .collect::<Vec<_>>(),
        [
            ("first", Some(TurnOutcome::Failed)),
            ("retry-turn-1", Some(TurnOutcome::Completed))
        ]
    );
    assert!(matches!(
        &session.snapshot().unwrap().messages[1].blocks[0],
        MessageBlock::Tool {
            state: ToolState::Completed,
            ..
        }
    ));
    session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, true);
    session.codex.retry = Retry::default();
    session.turn_id = Some("reconnecting".into());
    session.running();
    let reconnect = json!({"method":"error","params":{"turnId":"reconnecting","willRetry":true,"error":{"message":"Reconnecting... 1/5","codexErrorInfo":"responseStreamDisconnected"}}});
    session.codex_handle_record(reconnect.clone()).unwrap();
    let retry_view = |session: &NativeSession| {
        session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .rev()
            .find(|message| message.id.starts_with("codex-turn-error-reconnecting"))
            .and_then(|message| message.blocks.first())
            .and_then(|block| match block {
                MessageBlock::RuntimeFailure { retry, .. } => Some(retry.clone()),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(retry_view(&session), Some(RuntimeRetry::Native));
    session
        .codex_handle_record(
            json!({"method":"thread/tokenUsage/updated","params":{"turnId":"reconnecting"}}),
        )
        .unwrap();
    session.codex_handle_record(json!({"method":"item/completed","params":{"turnId":"reconnecting","item":{"id":"late-tool","type":"commandExecution","status":"completed","command":"true"}}})).unwrap();
    session.codex_handle_record(json!({"method":"item/agentMessage/delta","params":{"turnId":"stale-turn","itemId":"stale","delta":"old output"}})).unwrap();
    session.codex_handle_record(json!({"method":"item/reasoning/textDelta","params":{"turnId":"reconnecting","delta":""}})).unwrap();
    assert_eq!(retry_view(&session), Some(RuntimeRetry::Native));
    session.codex_handle_record(json!({"method":"item/reasoning/textDelta","params":{"turnId":"reconnecting","delta":"resumed reasoning"}})).unwrap();
    session.codex_poll_retry().unwrap();
    assert_eq!(retry_view(&session), Some(RuntimeRetry::Recovered));
    assert!(session.turn_running());
    assert!(!session.snapshot().unwrap().messages.iter().any(|message| message.blocks.iter().any(|block| matches!(block, MessageBlock::RuntimeFailure { detail, .. } if detail.ends_with(super::super::codex::NATIVE_RETRY_DETAIL)))));
    session.codex_handle_record(reconnect).unwrap();
    assert_eq!(retry_view(&session), Some(RuntimeRetry::Native));
    assert!(
        session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.id == "codex-turn-error-reconnecting-reconnect-1")
    );
    session.codex_handle_record(json!({"method":"error","params":{"turnId":"reconnecting","willRetry":false,"error":{"message":"retry exhausted","codexErrorInfo":"serverOverloaded"}}})).unwrap();
    session.codex_poll_retry().unwrap();
    assert_eq!(retry_view(&session), None);
    session.codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"reconnecting","status":"failed"}}})).unwrap();
    assert_eq!(session.snapshot().unwrap().run_state, RunState::Failed);
    assert_eq!(retry_view(&session), None);
    assert!(!matches!(session.codex.retry.phase, Phase::Waiting { .. }));
    session.codex.retry = Retry::default();
    fail(&mut session, "second", "serverOverloaded", false);
    session.cancel().unwrap();
    assert!(!session.turn_running());
    assert!(!matches!(session.codex.retry.phase, Phase::Waiting { .. }));
    fail(&mut session, "native", "serverOverloaded", true);
    assert!(!session.turn_running());
    assert!(!matches!(session.codex.retry.phase, Phase::Waiting { .. }));
    assert!(session.snapshot().unwrap().messages.iter().all(|message| {
        message.blocks.iter().all(|block| match block {
            MessageBlock::RuntimeFailure { detail, retry, .. } => {
                *retry == Some(RuntimeRetry::Native)
                    || !detail.ends_with(super::super::codex::NATIVE_RETRY_DETAIL)
            }
            _ => true,
        })
    }));
    session.codex.retry.native = false;
    fail(&mut session, "other", "internalServerError", false);
    assert!(!session.turn_running());
    assert!(!matches!(session.codex.retry.phase, Phase::Waiting { .. }));
    for (turn, code) in [
        ("limiter", "rateLimitExceeded"),
        (
            "failed-attempts",
            r#"{"responseTooManyFailedAttempts":{"httpStatusCode":429}}"#,
        ),
    ] {
        fail(&mut session, turn, code, false);
        assert!(session.turn_running());
        assert!(matches!(session.codex.retry.phase, Phase::Waiting { .. }));
        session.cancel().unwrap();
    }
    fail(&mut session, "account-cap", "usageLimitExceeded", false);
    assert!(!session.turn_running());
    assert!(!matches!(session.codex.retry.phase, Phase::Waiting { .. }));
    session.codex.retry.attempts = MAXIMUM;
    fail(&mut session, "exhausted", "serverOverloaded", false);
    assert!(!session.turn_running());
    let old_activity = session
        .snapshot()
        .unwrap()
        .executions
        .current
        .as_ref()
        .unwrap()
        .id
        .clone();
    session.resume(Some("high".into()), None).unwrap();
    assert_eq!(session.codex.retry.attempts, 0);
    assert_eq!(session.codex.retry.effort.as_deref(), Some("high"));
    assert_ne!(
        session
            .snapshot()
            .unwrap()
            .executions
            .current
            .as_ref()
            .unwrap()
            .id,
        old_activity
    );
    assert_eq!(session.turn_id.as_deref(), Some("retry-turn-2"));
    fail(&mut session, "retry-turn-2", "serverOverloaded", false);
    assert!(matches!(session.codex.retry.phase, Phase::Waiting { .. }));
    session.fail_connection("test");
    assert!(!session.turn_running());
    assert!(
        session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .all(|m| m.blocks.iter().all(|b| !matches!(
                b,
                MessageBlock::RuntimeFailure {
                    retry: Some(RuntimeRetry::Waiting { .. } | RuntimeRetry::Native),
                    ..
                }
            )))
    );
    session.truncate_snapshot(1);
    assert_eq!(
        session
            .snapshot()
            .unwrap()
            .executions
            .record("user")
            .unwrap()
            .outcome,
        None
    );
    drop(session);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn delayed_retry_ack_does_not_block_poll_or_stop_and_early_completion_is_kept() {
    let root = std::env::temp_dir().join(format!(
        "velune-retry-barrier-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let binary = root.join("codex");
    std::fs::write(&binary, r#"#!/usr/bin/python3
import sys,json,os,threading,time
if '--version' in sys.argv:
 print('codex-cli 0.166.0');sys.exit()
root=os.environ['CODEX_HOME']
lock=threading.Lock()
def emit(value):
 with lock: print(json.dumps(value),flush=True)
def start(request):
 open(root+'/waiting','w').close()
 while not os.path.exists(root+'/release'): time.sleep(.005)
 # Notifications can precede the start reply, including items and terminal.
 emit({'method':'item/completed','params':{'threadId':'test','turnId':'recovery','item':{'id':'reply','type':'agentMessage','text':'done'}}})
 emit({'method':'turn/started','params':{'threadId':'test','turn':{'id':'recovery'}}})
 time.sleep(.02)
 emit({'id':request,'result':{'turn':{'id':'recovery'}}})
for line in sys.stdin:
 r=json.loads(line)
 with open(root+'/requests','a') as f:f.write(line)
 if r.get('method')=='turn/start':threading.Thread(target=start,args=(r['id'],),daemon=True).start()
 elif r.get('method')=='turn/interrupt':
  emit({'id':r['id'],'result':{}})
  emit({'method':'turn/completed','params':{'threadId':'test','turn':{'id':r['params']['turnId'],'status':'completed'}}})
 elif 'id' in r:emit({'id':r['id'],'result':{}})
"#).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = NativeConfig {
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
    };
    let mut a = NativeSession::connect(config.clone()).unwrap();
    let mut b = NativeSession::connect(config).unwrap();
    for session in [&mut a, &mut b] {
        session.replace_snapshot("test", Some(&root), "codex", vec![]);
        session
            .snapshot
            .as_mut()
            .unwrap()
            .executions
            .begin(ExecutionKind::UserTurn, false);
        session.message(serde_json::from_value(json!({"id":"u","role":"user","completed":true,"blocks":[{"kind":"text","text":"ORIGINAL"}]})).unwrap());
        session.turn_id = Some("original".into());
        session.running();
    }
    let error = json!({"message":"busy","codexErrorInfo":"serverOverloaded"});
    a.codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"original","status":"failed","error":error}}})).unwrap();
    if let Phase::Waiting { deadline, .. } = &mut a.codex.retry.phase {
        *deadline = Instant::now();
    }
    let started = Instant::now();
    a.poll().unwrap();
    assert!(started.elapsed() < Duration::from_millis(500));
    for _ in 0..100 {
        if root.join("waiting").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(root.join("waiting").exists());
    assert_eq!(b.snapshot().unwrap().conversation.id, "codex:test");
    let started = Instant::now();
    b.cancel().unwrap();
    a.cancel().unwrap();
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(a.snapshot().unwrap().run_state, RunState::Stopping);
    std::fs::write(root.join("release"), "").unwrap();
    for _ in 0..200 {
        a.poll().unwrap();
        if !a.turn_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!a.turn_running());
    assert_eq!(
        a.snapshot()
            .unwrap()
            .executions
            .record("u")
            .unwrap()
            .outcome,
        Some(TurnOutcome::Completed)
    );
    assert!(
        a.snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.id == "reply")
    );
    let requests = std::fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(
        requests
            .lines()
            .filter(|l| l.contains("turn/start"))
            .count(),
        1
    );
    assert_eq!(
        requests
            .lines()
            .filter(|l| l.contains("turn/interrupt") && l.contains("recovery"))
            .count(),
        1
    );
    assert!(!requests.contains("ORIGINAL"));
    std::fs::remove_file(root.join("release")).unwrap();
    b.poll().unwrap();
    b.snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, true);
    b.codex.retry = Retry::default();
    b.turn_id = Some("second".into());
    b.running();
    b.codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"second","status":"failed","error":{"message":"busy","codexErrorInfo":"serverOverloaded"}}}})).unwrap();
    if let Phase::Waiting { deadline, .. } = &mut b.codex.retry.phase {
        *deadline = Instant::now();
    }
    b.poll().unwrap();
    let request = match b.codex.retry.phase {
        Phase::Starting { request, .. } => request,
        _ => panic!("retry was not dispatched"),
    };
    b.fail_connection("test");
    b.codex_handle_record(json!({"id":request,"result":{"turn":{"id":"late"}}}))
        .unwrap();
    assert_eq!(b.snapshot().unwrap().run_state, RunState::Failed);
    assert!(
        b.snapshot()
            .unwrap()
            .messages
            .iter()
            .all(|m| m.blocks.iter().all(|block| !matches!(
                block,
                MessageBlock::RuntimeFailure {
                    retry: Some(RuntimeRetry::Waiting { .. } | RuntimeRetry::Native),
                    ..
                }
            )))
    );
    a.snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, true);
    a.codex.retry = Retry::default();
    a.turn_id = Some("rejected-source".into());
    a.running();
    a.codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"rejected-source","status":"failed","error":{"message":"busy","codexErrorInfo":"serverOverloaded"}}}})).unwrap();
    if let Phase::Waiting { deadline, .. } = &mut a.codex.retry.phase {
        *deadline = Instant::now();
    }
    a.poll().unwrap();
    let request = match a.codex.retry.phase {
        Phase::Starting { request, .. } => request,
        _ => panic!("retry was not dispatched"),
    };
    a.codex_handle_record(json!({"id":request,"error":{"message":"synthetic rejection"}}))
        .unwrap();
    assert!(!a.turn_running());
    assert!(a.snapshot().unwrap().messages.iter().any(|m| m.blocks.iter().any(|block| matches!(block, MessageBlock::RuntimeFailure { detail, retry: None, .. } if detail.contains("synthetic rejection")))));
    drop(a);
    drop(b);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unknown_terminal_turn_status_fails_the_turn_instead_of_hanging() {
    let (_root, mut session) = recovery_session();
    session.turn_id = Some("odd".into());
    session.running();
    session
        .codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"odd","status":"cancelledByServer"}}}))
        .unwrap();
    assert!(!session.turn_running(), "未知终态不应让轮次永不结束");
    assert_eq!(session.snapshot().unwrap().run_state, RunState::Failed);

    // 反例：明确的非终态不收尾。
    let (_root, mut session) = recovery_session();
    session.turn_id = Some("live".into());
    session.running();
    session
        .codex_handle_record(json!({"method":"turn/completed","params":{"turn":{"id":"live","status":"inProgress"}}}))
        .unwrap();
    assert!(session.turn_running());
}

#[test]
fn error_notification_without_will_retry_is_kept_as_terminal_detail() {
    let (_root, mut session) = recovery_session();
    session.turn_id = Some("drift".into());
    session.running();
    session
        .codex_handle_record(json!({"method":"error","params":{"turnId":"drift","error":{"codexErrorInfo":"usageLimitExceeded"}}}))
        .unwrap();
    let failure = session
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .flat_map(|m| &m.blocks)
        .find_map(|b| match b {
            MessageBlock::RuntimeFailure { failure, retry, .. } => Some((*failure, retry.clone())),
            _ => None,
        })
        .expect("error recorded");
    assert_eq!(failure, (RuntimeFailureKind::QuotaExceeded, None));
}

#[test]
fn user_input_request_without_questions_is_rejected_not_fatal() {
    let (root, mut session) = recovery_session();
    session.turn_id = Some("ask".into());
    session.running();
    session
        .codex_handle_record(json!({"id":77,"method":"item/tool/requestUserInput","params":{"threadId":"synthetic"}}))
        .unwrap();
    for _ in 0..100 {
        session.poll().unwrap();
        let log = std::fs::read_to_string(root.join("requests.log")).unwrap_or_default();
        if log.contains("Invalid questions") {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("request was not rejected");
}
