use super::*;
use std::os::unix::fs::PermissionsExt;
use velune_test_support::TempRoot;

mod answers;
mod background;
mod compaction;
mod composed;
mod diagnostics;
mod failure;
mod native_queue;
mod recovery;

struct Fixture {
    root: TempRoot,
    session: NativeSession,
}
impl Fixture {
    fn new() -> Self {
        Self::with_version("2.1.292")
    }
    fn with_version(version: &str) -> Self {
        let root = TempRoot::new("background");
        let binary = root.join("claude");
        std::fs::write(&binary, r#"#!/usr/bin/python3
import json,sys,os
if '--version' in sys.argv:
 print('2.1.292 (Claude Code)');sys.exit(0)
with open(os.path.join(os.path.dirname(__file__),'launches'),'a') as f: f.write(str(os.getpid())+'\n')
effort = None
for line in sys.stdin:
 request=json.loads(line)
 with open(os.path.join(os.path.dirname(__file__),'requests.jsonl'),'a') as f: f.write(json.dumps(request)+'\n')
 if request.get('type')=='control_request':
  control=request['request']
  method=control['subtype']
  response={}
  status='success'
  if method=='initialize':
   assert os.environ['CLAUDE_CODE_BG_TASKS_REPORT_RUNNING']=='0'
   response={'session_state':'idle'}
  elif method=='test_emit':
   for record in control['records']: print(json.dumps(record),flush=True)
  elif method=='cancel_async_message':
   marker=os.path.join(os.path.dirname(__file__),'cancel-true')
   if os.path.exists(marker) and open(marker).read()==control.get('message_uuid'):
    response={'cancelled':True,'message_uuid':control['message_uuid']}
   else: response={'cancelled':False}
  elif method=='set_model':
   response={'model':control['model']}
   if control['model']=='reject': status='error'
  elif method=='apply_flag_settings':
   effort=control['settings']['effortLevel']
  elif method=='get_settings':
   response={'effective': {'effortLevel':effort}, 'applied': {'effort':effort}}
  elif method=='set_permission_mode':
   response={'mode':control['mode']} if control['mode']!='auto' else {}
  print(json.dumps({'type':'control_response','response':{'subtype':status,'request_id':request['request_id'],'response':response}}),flush=True)
"#.replace("2.1.292", version)).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut session = NativeSession::connect(NativeConfig {
            execution: crate::execution::ExecutionTarget::Local,
            environment_settings: Default::default(),
            os_home: Some(root.to_path_buf()),
            kind: NativeKind::ClaudeCode,
            binary,
            node_binary: None,
            agent_dir: root.to_path_buf(),
            resources_directory: root.to_path_buf(),
            projection_directory: root.to_path_buf(),
            gateway: None,
            auto_compaction: None,
            mcp_servers: vec![],
            session_agents: vec![],
            session_resources: Default::default(),
        })
        .unwrap();
        session.replace_snapshot("parent", Some(root.path()), "runtime", vec![]);
        session.native_id = Some("parent".into());
        session.running();
        Self { root, session }
    }
    fn event(&mut self, value: Value) {
        self.session.claude_handle_record(value).unwrap();
    }
    fn until(&mut self, condition: impl Fn(&NativeSession) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !condition(&self.session) {
            assert!(
                std::time::Instant::now() < deadline,
                "Claude peer did not settle"
            );
            self.session.poll().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn task(&self, title: &str) -> Retained<BackgroundTaskInfo> {
        self.session.background_tasks().unwrap().map(|list| {
            list.tasks
                .into_iter()
                .find(|task| task.title == title)
                .unwrap()
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.session.shutdown();
    }
}

fn composed_input() -> crate::TurnInput {
    crate::TurnInput {
        text: "composed prompt".into(),
        images: vec![],
        effort: None,
        permission_mode: None,
    }
}

#[test]
fn claude_composed_waits_for_the_exact_native_start_receipt() {
    let mut f = Fixture::with_version("2.1.286");
    f.session.settle(RunState::Idle);
    assert!(f.session.supports_claude_composed_acceptance());
    let id = f.session.send_claude_composed(&composed_input()).unwrap();
    assert!(f.session.turn_running());
    assert!(f.session.snapshot().unwrap().messages.is_empty());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        f.session.poll().unwrap();
        let requests = std::fs::read_to_string(f.root.join("requests.jsonl")).unwrap();
        if requests
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|frame| frame["type"] == "user" && frame["uuid"] == id)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Claude did not read the input"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(f.session.take_claude_composed_acceptance().is_none());
    assert!(f.session.snapshot().unwrap().messages.is_empty());

    for (state, session, command) in [
        ("started", "different-session", id.as_str()),
        ("started", "parent", "other-command"),
    ] {
        f.event(json!({
            "type":"command_lifecycle", "state":state,
            "command_uuid":command, "session_id":session
        }));
    }
    f.event(json!({
        "type":"result", "subtype":"success",
        "origin":{"kind":"task-notification","runId":"other-run"}
    }));
    f.event(json!({"type":"system", "subtype":"session_state_changed", "state":"idle"}));
    assert!(f.session.turn_running());
    assert!(f.session.take_claude_composed_acceptance().is_none());
    assert!(f.session.snapshot().unwrap().messages.is_empty());

    for _ in 0..2 {
        f.event(json!({
            "type":"command_lifecycle", "state":"started",
            "command_uuid":id, "session_id":"parent"
        }));
    }
    assert_eq!(
        f.session.take_claude_composed_acceptance(),
        Some(ClaudeComposedAcceptance::Accepted {
            message_id: id.clone()
        })
    );
    assert!(f.session.take_claude_composed_acceptance().is_none());
    let messages = &f.session.snapshot().unwrap().messages;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, id);
    assert_eq!(messages[0].role, MessageRole::User);
}

#[test]
fn claude_composed_terminal_before_receipt_preserves_background_and_is_indeterminate() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.event(json!({
        "type":"system", "subtype":"task_started", "task_id":"shell",
        "run_id":"run", "task_type":"local_bash", "is_backgrounded":true
    }));
    f.session.settle(RunState::Idle);
    assert!(f.session.has_background_work());
    let id = f.session.send_claude_composed(&composed_input()).unwrap();
    f.until(|session| session.turn_running());
    f.event(json!({"type":"result", "subtype":"success", "user_message_uuid":id}));
    f.event(json!({"type":"system", "subtype":"session_state_changed", "state":"idle"}));
    assert!(matches!(
        f.session.take_claude_composed_acceptance(),
        Some(ClaudeComposedAcceptance::Indeterminate { message_id, .. }) if message_id == id
    ));
    assert!(f.session.snapshot().unwrap().messages.is_empty());
    assert!(f.session.has_background_work());
    assert!(!f.session.process_ended);
}

#[test]
fn claude_composed_compatibility_send_still_publishes_without_receipt() {
    let mut f = Fixture::with_version("2.1.286");
    f.session.settle(RunState::Idle);
    f.session.send(&composed_input()).unwrap();
    assert_eq!(f.session.snapshot().unwrap().messages.len(), 1);
    assert!(f.session.take_claude_composed_acceptance().is_none());
}

#[test]
fn claude_composed_rejects_a_write_the_transport_proves_was_skipped() {
    let mut f = Fixture::with_version("2.1.327");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let (writer, receipt) = crate::transport::WriteReceipt::test_pending(deadline);
    f.session.claude.composed_prompt = Some(claude_composed::PendingPrompt::new(
        Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: "skipped".into(),
            role: MessageRole::User,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![],
        },
        receipt,
        deadline,
    ));
    writer
        .send(crate::transport::WriteOutcome::NotWritten(
            std::io::Error::new(std::io::ErrorKind::TimedOut, "write expired in queue"),
        ))
        .unwrap();
    f.session.poll().unwrap();
    assert_eq!(
        f.session.take_claude_composed_acceptance(),
        Some(ClaudeComposedAcceptance::Rejected {
            message_id: "skipped".into(),
            detail: "write expired in queue".into(),
        })
    );
    assert!(!f.session.turn_running());
    assert!(f.session.snapshot().unwrap().messages.is_empty());
}

#[test]
fn claude_reuses_the_child_with_live_settings_and_settles_the_matching_result() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.claude.applied_effort = Some("medium".into());
    f.session.claude.effort_confirmed = true;
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"run","task_type":"local_bash","description":"shell","is_backgrounded":true}));
    f.session.settle(RunState::Idle);
    assert!(f.session.has_background_work());
    let launches = std::fs::read(f.root.join("launches")).unwrap();
    let input = crate::TurnInput {
        effort: Some("high".into()),
        permission_mode: Some("manual".into()),
        ..composed_input()
    };
    let model = ModelSelection::Native {
        provider_id: None,
        model_id: "haiku".into(),
    };
    let plan = crate::LiveConversation::send_plan(
        &f.session,
        &SendSettings {
            selection: Some(&model),
            previous_selection: crate::send_plan::PreviousSelection::RuntimeDefault,
            auto_compactions: &[],
            preparation_changed: false,
            effort: input.effort.as_deref(),
            permission_mode: input.permission_mode.as_deref(),
        },
    );
    assert!(matches!(plan, SendPlan::Write { .. }));
    f.session.send_planned(&input, plan, None).unwrap();
    f.until(|session| session.turn_running());
    assert_eq!(std::fs::read(f.root.join("launches")).unwrap(), launches);
    assert_eq!(f.session.claude.applied_model.as_deref(), Some("haiku"));
    assert_eq!(f.session.claude.applied_effort.as_deref(), Some("high"));
    assert_eq!(f.session.claude.permission_mode.as_deref(), Some("manual"));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"running"}));
    f.event(json!({"type":"system","subtype":"task_updated","task_id":"shell","run_id":"run","patch":{"status":"completed"}}));
    f.event(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    assert!(!f.session.has_background_work());
    assert!(f.session.claude.task_notifications.pending());

    let user = f
        .session
        .snapshot()
        .unwrap()
        .messages
        .last()
        .unwrap()
        .id
        .clone();
    f.event(json!({"type":"result","subtype":"success","user_message_uuid":user}));
    f.event(json!({"type":"command_lifecycle","state":"completed","command_uuid":"old"}));
    assert!(f.session.turn_running());
    f.event(json!({"type":"command_lifecycle","state":"completed","command_uuid":user}));
    assert!(!f.session.turn_running());
    f.session.end_spent_process();
    assert!(!f.session.process_ended);
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    assert!(!f.session.claude.task_notifications.pending());
    assert!(!f.session.process_ended);
    let frames: Vec<Value> = std::fs::read_to_string(f.root.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.last().unwrap()["priority"], "later");
}

#[test]
fn claude_callback_accepts_next_input_and_result_can_settle_both() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.claude.effort_confirmed = true;
    f.session.settle(RunState::Idle);
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"task","task_type":"local_bash","is_backgrounded":true}));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"task","status":"completed"}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"running"}));
    let launches = std::fs::read(f.root.join("launches")).unwrap();
    f.session.send(&composed_input()).unwrap();
    let user = f
        .session
        .snapshot()
        .unwrap()
        .messages
        .last()
        .unwrap()
        .id
        .clone();
    let origin = json!({"kind":"task-notification","runId":"task"});
    f.event(json!({"type":"result","subtype":"error","origin":{"kind":"task-notification","runId":"other"},"usage":{"input_tokens":999}}));
    assert!(f.session.turn_running());
    assert!(f.session.claude.task_notifications.pending());
    f.event(json!({"type":"command_lifecycle","state":"completed","command_uuid":user}));
    f.event(
        json!({"type":"result","subtype":"success","user_message_uuids":[user],"origin":origin,
               "usage":{"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":4}}),
    );
    assert!(!f.session.turn_running());
    assert!(!f.session.claude.task_notifications.pending());
    assert_eq!(
        f.session
            .snapshot()
            .unwrap()
            .executions
            .records
            .last()
            .unwrap()
            .outcome,
        Some(TurnOutcome::Completed)
    );
    super::compaction_tests::wait_for_turn_usage(&mut f.session);
    let snapshot = f.session.snapshot().unwrap();
    assert_eq!(
        snapshot
            .messages
            .last()
            .unwrap()
            .turn_usage
            .as_ref()
            .unwrap()
            .input_tokens,
        Some(10)
    );
    assert_eq!(std::fs::read(f.root.join("launches")).unwrap(), launches);
}

#[test]
fn claude_retains_the_child_across_polls_until_a_late_callback() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.claude.effort_confirmed = true;
    f.session.settle(RunState::Idle);
    f.event(
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[
            {"task_id":"shell","run_id":"run","task_type":"local_bash"},
            {"task_id":"other","run_id":"second","task_type":"local_agent"}
        ]}),
    );
    f.event(json!({"type":"system","subtype":"task_updated","task_id":"shell","run_id":"run","patch":{"status":"failed"}}));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"other","run_id":"second","status":"completed"}));
    f.session.poll().unwrap();
    assert!(!f.session.process_ended);

    f.event(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    std::thread::sleep(std::time::Duration::from_millis(250));
    f.session.poll().unwrap();
    assert!(!f.session.process_ended);
    assert!(
        f.session.has_pending_metadata(),
        "the application must retain its gateway"
    );
    assert_eq!(f.session.work_status(), crate::work::WorkStatus::Settled);
    assert!(matches!(
        f.session.plan_input(&composed_input()),
        SendPlan::Write { .. }
    ));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"run","status":"failed"}));
    f.event(json!({"type":"result","subtype":"success","origin":{"kind":"task-notification","runId":"run"}}));
    f.session.poll().unwrap();
    assert!(!f.session.process_ended, "a result only clears its own run");
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"running"}));
    f.session.poll().unwrap();
    assert!(!f.session.process_ended);
    f.event(json!({"type":"result","subtype":"success","origin":{"kind":"task-notification","runId":"second"}}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    f.session.poll().unwrap();
    assert!(!f.session.process_ended);
    assert!(!f.session.claude.task_notifications.pending());
}

#[test]
fn claude_host_stopped_background_does_not_wait_for_a_callback() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.settle(RunState::Idle);
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"stopped","task_type":"local_bash","is_backgrounded":true}));
    f.event(json!({"type":"system","subtype":"task_started","task_id":"inline","run_id":"inline-run","task_type":"local_bash","is_backgrounded":false}));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"inline","run_id":"inline-run","status":"completed"}));
    let public = f.session.claude.task_runs["shell"].clone();
    f.session.claude_mark_task_stopping("stop".into(), &public);
    f.event(json!({"type":"system","subtype":"task_updated","task_id":"shell","run_id":"stopped","patch":{"status":"killed"}}));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"stopped","status":"stopped"}));
    assert!(f.session.claude.task_notifications.pending());
    f.event(json!({"type":"control_response","response":{"request_id":"stop","subtype":"success","response":{}}}));
    assert!(!f.session.claude.task_notifications.pending());
    f.session.poll().unwrap();
    assert!(!f.session.process_ended);
}

#[test]
fn claude_live_model_rejection_preserves_background_and_sends_no_user_frame() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","task_type":"local_bash"}));
    f.session.settle(RunState::Idle);
    let model = ModelSelection::Native {
        provider_id: None,
        model_id: "reject".into(),
    };
    let plan = crate::LiveConversation::send_plan(
        &f.session,
        &SendSettings {
            selection: Some(&model),
            previous_selection: crate::send_plan::PreviousSelection::RuntimeDefault,
            auto_compactions: &[],
            preparation_changed: false,
            effort: None,
            permission_mode: None,
        },
    );
    let message_id = f
        .session
        .send_claude_composed_planned(&composed_input(), plan)
        .unwrap();
    f.until(|session| session.claude.composed_acceptance.is_some());
    assert!(matches!(f.session.take_claude_composed_acceptance(),
        Some(ClaudeComposedAcceptance::Rejected { message_id: id, .. }) if id == message_id));
    assert!(f.session.has_background_work());
    assert!(!f.session.turn_running());
    assert!(f.session.snapshot().unwrap().messages.is_empty());
    assert!(
        !std::fs::read_to_string(f.root.join("requests.jsonl"))
            .unwrap()
            .contains(r#""type": "user""#)
    );
}

#[test]
fn claude_unconfirmed_permission_cannot_be_inherited_by_a_later_turn() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.claude.effort_confirmed = true;
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","task_type":"local_bash"}));
    f.session.settle(RunState::Idle);
    let input = crate::TurnInput {
        permission_mode: Some("auto".into()),
        ..composed_input()
    };
    f.session.send(&input).unwrap();
    f.until(|session| session.dependencies.is_none());
    assert!(f.session.has_background_work());
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .all(|message| message.role != MessageRole::User)
    );
    assert!(matches!(
        f.session.plan_input(&composed_input()),
        SendPlan::Relaunch { .. }
    ));

    let input = crate::TurnInput {
        permission_mode: Some("manual".into()),
        ..input
    };
    f.session.send(&input).unwrap();
    f.until(|session| session.turn_running());
    assert_eq!(f.session.claude.permission_mode.as_deref(), Some("manual"));
    assert!(f.session.has_background_work());
}

#[test]
fn claude_old_cli_plan_relaunches_for_changed_settings() {
    let mut f = Fixture::with_version("2.1.326");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.claude.applied_effort = Some("medium".into());
    f.session.claude.effort_confirmed = true;
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","task_type":"local_bash"}));
    f.session.settle(RunState::Idle);
    assert!(matches!(
        f.session.plan_current(Some("high"), None),
        SendPlan::Relaunch { .. }
    ));
    let input = crate::TurnInput {
        effort: Some("high".into()),
        ..composed_input()
    };
    assert_eq!(
        f.session.send(&input).unwrap_err().code(),
        "outstanding_work"
    );
}

#[test]
fn claude_auto_compaction_change_waits_for_the_background_child() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"run","task_type":"local_bash","is_backgrounded":true}));
    f.session.settle(RunState::Idle);
    assert!(matches!(
        f.session.plan_current(None, None),
        SendPlan::Write { .. }
    ));

    f.session
        .set_auto_compaction(Some(AutoCompactionSetting::Claude {
            window_tokens: 700_000,
        }));
    let input = crate::TurnInput {
        text: "Next turn".into(),
        effort: None,
        permission_mode: None,
        images: vec![],
    };
    assert_eq!(
        f.session.send(&input).unwrap_err().code(),
        "outstanding_work"
    );
    assert!(f.session.has_background_work());
    assert!(!f.session.process_ended);
}

mod wakeups;
