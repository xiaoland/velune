use super::*;
use std::collections::HashSet;
use std::time::{Duration, Instant};
use velune_test_support::TempRoot;

mod scope;

struct Fixture {
    session: PiSession,
    root: TempRoot,
}
impl Fixture {
    fn new(script: &str) -> Self {
        let root = TempRoot::new("pi-owner-port");
        let helper = root.join("rpc.py");
        std::fs::write(&helper, script).unwrap();
        let config: Config = serde_json::from_value(json!({"execution":{"kind":"local"},"os_home":root.path(),"binary":"/usr/bin/python3","node_binary":"/usr/bin/python3","rpc_entry":helper})).unwrap();
        let client = Client::spawn(config.clone()).unwrap();
        let mut session = PiSession::new(config);
        session.start(
            client,
            PiProjection::new(ConversationSummary {
                initiator: None,
                native_read_state: None,
                id: "pi:synthetic".into(),
                runtime_id: "pi".into(),
                title: crate::conversation::ConversationTitle::Untitled,
                cwd: None,
                created_at_unix_ms: None,
                updated_at_unix_ms: None,
                native_activity: None,
                content_version: None,
                can_rename: false,
                can_delete: false,
                parent_conversation_id: None,
                fork_parent_id: None,
            }),
        );
        Self { session, root }
    }
    fn until(&mut self, predicate: impl Fn(&PiSession) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let start = Instant::now();
            self.session.poll();
            assert!(
                start.elapsed() < Duration::from_millis(200),
                "owner poll must not wait for writes or ACKs"
            );
            if predicate(&self.session) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected Pi state did not arrive"
            );
            thread_sleep();
        }
    }
}
fn thread_sleep() {
    std::thread::sleep(Duration::from_millis(5));
}
fn input(text: String) -> TurnInput {
    TurnInput {
        text,
        effort: None,
        permission_mode: None,
        images: vec![],
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.session.shutdown().unwrap();
    }
}

#[test]
fn fork_rename_waits_for_pi_and_installs_the_confirmed_title() {
    let mut fixture = Fixture::new(
        r#"
import json,sys,time
for line in sys.stdin:
 request=json.loads(line); command=request['type']; data={}
 if command=='get_commands': data={'commands':[]}
 if command=='set_session_name':
  time.sleep(0.06)
  if request['name']=='Rejected':
   print(json.dumps({'type':'response','command':command,'id':request['id'],'success':False,'error':'rename refused'}),flush=True)
   continue
 print(json.dumps({'type':'response','command':command,'id':request['id'],'success':True,'data':data}),flush=True)
"#,
    );
    let title = |session: &PiSession| session.snapshot().unwrap().conversation.title.clone();
    fixture.session.set_name_confirmed("Source (1)").unwrap();
    assert_eq!(title(&fixture.session).display_text(), "Source (1)");
    let error = fixture.session.set_name_confirmed("Rejected").unwrap_err();
    assert!(error.to_string().contains("rename refused"));
    assert_eq!(title(&fixture.session).display_text(), "Source (1)");
}

#[test]
fn pi_cancellation_releases_only_notifications_in_its_successful_clear_queue_ack() {
    let mut fixture = Fixture::new(
        r#"
import json,sys
def emit(value): print(json.dumps(value),flush=True)
clears=0
for line in sys.stdin:
 request=json.loads(line); command=request['type']; id=request['id']; data={}
 if command=='get_commands': data={'commands':[]}
 if command=='clear_queue':
  clears+=1
  data={'cancelledBackgroundNotificationIds':['removed']}
  if clears==1:
   emit({'type':'response','command':command,'id':'stale-clear','success':True,'data':data})
   emit({'type':'response','command':command,'id':id,'success':False,'error':'clear refused','data':data})
   continue
 emit({'type':'response','command':command,'id':id,'success':True,'data':data})
"#,
    );
    fixture.until(|session| !session.has_pending_metadata());
    let terminal =
        |id: &str| json!({"id":id,"status":"completed","notifyOnCompletion":true,"notified":true});
    fixture.session.apply_background_frame(&json!({
        "version":1,"kind":"snapshot","tasks":[terminal("removed")]
    }));
    let rejected = fixture.session.begin_cancel_confirmation().unwrap();
    fixture.until(|session| {
        session
            .running
            .as_ref()
            .unwrap()
            .wait(rejected)
            .unwrap()
            .result
            .is_some()
    });
    assert!(
        fixture
            .session
            .take_edit_wait_result(rejected)
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(fixture.session.has_pending_metadata());

    fixture.session.cancel().unwrap();
    fixture.until(|session| !session.background.pending_notifications.contains("removed"));
    assert!(!fixture.session.has_pending_metadata());

    fixture.session.apply_background_frame(&json!({
        "version":1,"kind":"snapshot","tasks":[terminal("removed"),terminal("later")]
    }));
    assert_eq!(
        fixture.session.background.pending_notifications,
        HashSet::from(["later".to_owned()])
    );
    fixture.session.observe_background_notification(&json!({
        "type":"message_end",
        "message":{"customType":"background-task-notification","details":{"id":"later"}}
    }));
    assert!(!fixture.session.has_pending_metadata());
}

#[test]
fn pi_session_blocked_stdin_keeps_poll_dialog_reply_and_cancel_nonblocking_without_replaying_input()
{
    let mut fixture = Fixture::new(
        r#"
import json,sys,os,time
root=os.path.dirname(__file__)
session_file=os.path.join(root,'session.jsonl')
def emit(v): print(json.dumps(v),flush=True)
emit({'type':'extension_ui_request','id':'dialog','method':'editor','title':'Edit'})
while not os.path.exists(os.path.join(root,'release')): time.sleep(.005)
pending=None
messages=[]
for line in sys.stdin:
 r=json.loads(line); c=r['type']; message=r.get('message',''); data={}
 with open(os.path.join(root,'requests'),'a') as f: f.write(json.dumps(r)+'\n')
 if c=='get_commands': data={'commands':[{'name':'velune-background-work'}]}
 elif c=='prompt' and message.startswith('/velune-projection-sync '):
  token=message.split(' ',1)[1]
  assert token==r['id']
  frame={'requestId':token,'snapshotVersion':1,'messages':messages,
         'messageIds':[m['id'] for m in messages],'identityConfirmations':[],
         'sessionFile':session_file,'cwd':root,'name':'Blocked input','createdUnixMs':1}
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.session-metadata','statusText':json.dumps(frame)})
  data={'disposition':'handled'}
 elif c=='prompt' and message.startswith('/velune-background-work '):
  frame={'version':1,'kind':'snapshot','parentSessionFile':session_file,'tasks':[]}
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1','statusText':json.dumps(frame)})
  data={'disposition':'handled'}
 elif c=='prompt':
  pending=r
  messages.append({'id':'user-once','role':'user','content':[{'type':'text','text':message}]})
  continue
 elif c=='extension_ui_response':
  if pending:
   emit({'type':'response','command':'prompt','id':pending['id'],'success':True,'data':{'disposition':'handled'}})
   pending=None
  continue
 if c=='abort': emit({'type':'agent_settled','aborted':True})
 emit({'type':'response','command':c,'id':r['id'],'success':True,'data':data})
"#,
    );
    fixture
        .session
        .send(&input("x".repeat(4 * 1024 * 1024)))
        .unwrap();
    fixture.until(|session| !session.snapshot().unwrap().pending_interactions.is_empty());
    for _ in 0..6 {
        let start = Instant::now();
        fixture.session.poll();
        assert!(start.elapsed() < Duration::from_millis(200));
        thread_sleep();
    }
    let start = Instant::now();
    fixture
        .session
        .reply(
            "dialog",
            crate::conversation::RuntimeInteractionReply::Cancel,
        )
        .unwrap();
    fixture
        .session
        .steer(&input("unsent steering".into()))
        .unwrap();
    fixture.session.cancel().unwrap();
    assert!(start.elapsed() < Duration::from_millis(200));
    assert!(!fixture.root.join("requests").exists());
    std::fs::write(fixture.root.join("release"), b"release").unwrap();
    fixture.until(|session| !session.turn_running() && !session.has_pending_metadata());
    let requests: Vec<Value> = std::fs::read_to_string(fixture.root.join("requests"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let user_prompts: Vec<_> = requests
        .iter()
        .filter(|request| {
            let message = request["message"].as_str().unwrap_or_default();
            request["type"] == "prompt"
                && !message.starts_with("/velune-projection-sync ")
                && !message.starts_with("/velune-background-work ")
        })
        .collect();
    assert_eq!(user_prompts.len(), 1);
    assert_eq!(user_prompts[0]["message"], "x".repeat(4 * 1024 * 1024));
    assert!(requests.iter().any(|request| {
        request["type"] == "prompt"
            && request["message"]
                .as_str()
                .unwrap()
                .starts_with("/velune-background-work ")
    }));
    for request in &requests {
        if request["type"] == "prompt"
            && let Some(token) = request["message"]
                .as_str()
                .unwrap()
                .strip_prefix("/velune-projection-sync ")
        {
            assert_eq!(Some(token), request["id"].as_str());
        }
    }
    assert_eq!(
        requests
            .iter()
            .filter(|request| request["type"] == "steer")
            .count(),
        0
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request["type"] == "extension_ui_response")
            .count(),
        1
    );
    let position = |kind| {
        requests
            .iter()
            .position(|request| request["type"] == kind)
            .unwrap()
    };
    assert!(position("extension_ui_response") < position("abort"));
    assert!(position("clear_queue") < position("abort"));
}

#[test]
fn pi_session_thinking_ack_dependency_does_not_hide_early_dialog_or_agent_start() {
    let mut fixture = Fixture::new(
        r#"
import json,sys,os
pending=None
def emit(v): print(json.dumps(v),flush=True)
def response(r): emit({'type':'response','id':r['id'],'command':r['type'],'success':True,'data':{'disposition':'handled','commands':[]}})
for line in sys.stdin:
 r=json.loads(line); c=r['type']
 with open(os.path.join(os.path.dirname(__file__),'requests'),'a') as f: f.write(c+'\n')
 if c=='set_thinking_level':
  pending=r
  emit({'type':'agent_start'})
  emit({'type':'extension_ui_request','id':'thinking-dialog','method':'editor','title':'Before ACK'})
  continue
 if c=='extension_ui_response': response(pending); continue
 response(r)
 if c=='prompt': emit({'type':'agent_settled'})
"#,
    );
    let mut turn = input("once".into());
    turn.effort = Some("high".into());
    fixture.session.send(&turn).unwrap();
    fixture.until(|session| !session.snapshot().unwrap().pending_interactions.is_empty());
    assert!(fixture.session.turn_running());
    assert!(
        !std::fs::read_to_string(fixture.root.join("requests"))
            .unwrap()
            .lines()
            .any(|line| line == "prompt")
    );
    fixture
        .session
        .reply(
            "thinking-dialog",
            crate::conversation::RuntimeInteractionReply::Cancel,
        )
        .unwrap();
    fixture.until(|session| !session.turn_running());
    let requests = std::fs::read_to_string(fixture.root.join("requests")).unwrap();
    assert_eq!(requests.lines().filter(|line| *line == "prompt").count(), 1);
    assert!(requests.find("extension_ui_response").unwrap() < requests.find("prompt").unwrap());
}

#[test]
fn pi_session_get_messages_receipt_is_ordered_history_fence_without_loss_or_replay() {
    let mut fixture = Fixture::new(
        r#"
import json,sys,os,time
root=os.path.dirname(__file__)
queries=0
def emit(v): print(json.dumps(v),flush=True)
def wait_for(name):
 while not os.path.exists(os.path.join(root,name)): time.sleep(.005)
old={'id':'m1','role':'user','content':[{'type':'text','text':'before history fence'}]}
new={'id':'m2','role':'user','content':[{'type':'text','text':'after history fence'}]}
for line in sys.stdin:
 r=json.loads(line); c=r['type']; message=r.get('message',''); data={'commands':[]}
 with open(os.path.join(root,'requests'),'a') as f: f.write(json.dumps(r)+'\n')
 if c=='prompt' and message.startswith('/velune-projection-sync '):
  queries+=1
  token=message.split(' ',1)[1]
  assert token==r['id']
  if queries==1:
   emit({'type':'agent_start'})
   emit({'type':'message_end','message':old})
  frame={'requestId':token,'snapshotVersion':1,'messages':[old],'messageIds':['m1'],
         'identityConfirmations':[],'sessionFile':os.path.join(root,'session.jsonl'),
         'cwd':root,'name':'History fence','createdUnixMs':1}
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.session-metadata','statusText':json.dumps(frame)})
  if queries==2: wait_for('receipt')
  data={'disposition':'handled'}
 elif c=='prompt' and message.startswith('/velune-background-work '):
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1',
        'statusText':json.dumps({'version':1,'kind':'snapshot','tasks':[]})})
  data={'disposition':'handled'}
 emit({'type':'response','command':c,'id':r['id'],'success':True,'data':data})
 if c=='prompt' and message.startswith('/velune-projection-sync '):
  if queries==1:
   wait_for('settle')
   emit({'type':'agent_settled'})
  else:
   emit({'type':'agent_start'})
   emit({'type':'message_end','message':new})
"#,
    );
    assert!(!fixture.session.sync_history("pi", None).unwrap());
    fixture.until(|session| {
        !session.running.as_ref().unwrap().history_pending
            && session.snapshot().unwrap().messages.len() == 1
    });
    assert!(!fixture.session.running.as_ref().unwrap().history_completed);
    assert!(fixture.session.turn_running());
    assert!(!fixture.session.snapshot().unwrap().actions.can_send);
    assert!(
        !fixture.session.sync_history("pi", None).unwrap(),
        "an early agent_start defers history replacement without losing its live row"
    );
    std::fs::write(fixture.root.join("settle"), b"settle").unwrap();
    fixture.until(|session| !session.turn_running() && !session.has_pending_metadata());
    assert!(!fixture.session.sync_history("pi", None).unwrap());
    fixture.until(|session| {
        session
            .running
            .as_ref()
            .unwrap()
            .pending
            .values()
            .any(|action| {
                matches!(action, PendingAction::HistoryMetadata(request)
                if matches!(request.snapshot, HistorySnapshot::Installed))
            })
    });
    assert!(fixture.session.running.as_ref().unwrap().history_pending);
    assert!(
        !fixture.session.running.as_ref().unwrap().history_completed,
        "the atomic frame alone cannot complete the receipt fence"
    );
    assert_eq!(fixture.session.snapshot().unwrap().messages.len(), 1);
    std::fs::write(fixture.root.join("receipt"), b"receipt").unwrap();
    fixture.until(|session| {
        session.running.as_ref().unwrap().history_completed
            && session.snapshot().unwrap().messages.len() == 2
    });
    let snapshot = fixture.session.snapshot().unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"],
        "events before and after the atomic history fence each survive exactly once"
    );
    assert_eq!(
        snapshot.conversation.id,
        format!("pi:{}", fixture.root.join("session.jsonl").display())
    );
    assert_eq!(snapshot.conversation.cwd.as_deref(), fixture.root.to_str());
    assert_eq!(snapshot.conversation.title.display_text(), "History fence");
    assert_eq!(snapshot.conversation.created_at_unix_ms, Some(1));
    assert!(fixture.session.turn_running());
    assert!(!snapshot.actions.can_send);
    let requests: Vec<Value> = std::fs::read_to_string(fixture.root.join("requests"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let queries: Vec<_> = requests
        .iter()
        .filter(|request| {
            request["type"] == "prompt"
                && request["message"]
                    .as_str()
                    .unwrap()
                    .starts_with("/velune-projection-sync ")
        })
        .collect();
    assert_eq!(queries.len(), 2);
    for query in queries {
        assert_eq!(
            query["message"]
                .as_str()
                .unwrap()
                .strip_prefix("/velune-projection-sync "),
            query["id"].as_str()
        );
    }
    assert!(
        !requests
            .iter()
            .any(|request| { request["type"] == "get_state" || request["type"] == "get_messages" })
    );
}

#[test]
fn pi_session_parent_settlement_requeries_inflight_background_snapshot_and_retains_live_work() {
    let mut fixture = Fixture::new(
        r#"
import json,sys,time
snapshots=0
def emit(v): print(json.dumps(v),flush=True)
for line in sys.stdin:
 r=json.loads(line); c=r['type']; data={}
 if c=='get_commands': data={'commands':[{'name':'velune-background-work'}]}
 if c=='prompt':
  snapshots+=1
  if snapshots==1:
   emit({'type':'agent_start'}); emit({'type':'agent_settled'})
   time.sleep(.15)
  frame={'version':1,'kind':'snapshot','tasks':[] if snapshots==1 else [{'id':'survivor','status':'running'}]}
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1','statusText':json.dumps(frame)})
  data={'disposition':'handled'}
 emit({'type':'response','command':c,'id':r['id'],'success':True,'data':data})
"#,
    );
    fixture.until(|session| session.background.refresh_queued);
    assert!(fixture.session.has_pending_metadata());
    assert!(!fixture.session.turn_running());
    fixture.until(|session| !session.has_pending_metadata());
    assert_eq!(fixture.session.background_tasks().tasks[0].id, "survivor");
    assert!(
        fixture.session.work_status() == crate::work::WorkStatus::Active,
        "parent settlement never releases surviving background work"
    );
}

#[test]
fn pi_observed_stop_rechecks_the_activity_after_clear_queue() {
    let mut fixture = Fixture::new(
        r#"
import json,sys
from pathlib import Path
for line in sys.stdin:
 r=json.loads(line); command=r['type']
 if command=='abort': Path(__file__).with_name('abort-written').touch()
 print(json.dumps({'type':'response','command':command,'id':r['id'],'success':True,'data':{'commands':[]}}),flush=True)
"#,
    );
    let begin_turn = |session: &mut PiSession| {
        let projection = &mut session.running.as_mut().unwrap().projection;
        projection.begin_turn();
        projection.apply_event(&json!({"type":"agent_start"}));
        session.active_cancel_activity().unwrap().to_owned()
    };
    let first = begin_turn(&mut fixture.session);
    let stop = fixture
        .session
        .begin_observed_cancel_confirmation()
        .unwrap();
    fixture
        .session
        .running
        .as_mut()
        .unwrap()
        .projection
        .apply_event(&json!({"type":"agent_settled"}));
    let next = begin_turn(&mut fixture.session);
    assert_ne!(first, next);
    fixture.until(|session| {
        session
            .running
            .as_ref()
            .unwrap()
            .wait(stop)
            .unwrap()
            .result
            .is_some()
    });
    assert!(matches!(
        fixture.session.take_confirmation(stop).unwrap(),
        Some(Err(Error::StopTargetChanged))
    ));
    assert_eq!(
        fixture.session.active_cancel_activity(),
        Some(next.as_str())
    );
    assert!(!fixture.root.join("abort-written").exists());
}

#[test]
fn pi_session_cancel_does_not_start_a_queued_compaction_after_abort_or_wait_for_its_result() {
    let mut fixture = Fixture::new(
        r#"
import json,sys,os
compact=None
def emit(v): print(json.dumps(v),flush=True)
for line in sys.stdin:
 r=json.loads(line); c=r['type']
 with open(os.path.join(os.path.dirname(__file__),'requests'),'a') as f: f.write(c+'\n')
 if c=='compact':
  compact=r
  emit({'type':'compaction_start'})
  continue
 if c=='abort' and compact:
  emit({'type':'compaction_end','aborted':True})
  emit({'type':'response','command':'compact','id':compact['id'],'success':False,'error':'aborted'})
  emit({'type':'agent_settled','aborted':True})
 emit({'type':'response','command':c,'id':r['id'],'success':True,'data':{'commands':[]}})
"#,
    );
    fixture.session.compact().unwrap();
    fixture.session.cancel().unwrap();
    fixture.until(|session| !session.turn_running());
    let requests = std::fs::read_to_string(fixture.root.join("requests")).unwrap();
    assert_eq!(
        requests.lines().filter(|line| *line == "compact").count(),
        1
    );
    assert!(requests.find("compact").unwrap() < requests.find("clear_queue").unwrap());
    assert!(requests.find("clear_queue").unwrap() < requests.find("abort").unwrap());
    assert!(fixture.session.snapshot().unwrap().actions.can_send);
}

#[test]
fn pi_prompt_rejection_does_not_end_an_extension_run() {
    let mut fixture = Fixture::new(
        r#"
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
def emit(**frame): print(json.dumps(frame), flush=True)
for line in sys.stdin:
 req = json.loads(line)
 if req['type'] == 'prompt':
  emit(type='agent_start')
  emit(type='response',command='prompt',id=req['id'],success=False,error='Agent is already processing')
  while not (root/'finish').exists(): time.sleep(.005)
  assistant={'role':'assistant','content':[{'type':'text','text':'extension reply'}],'stopReason':'stop'}
  emit(type='message_start',message=assistant)
  emit(type='message_end',message=assistant)
  emit(type='agent_settled',aborted=False)
 else:
  emit(type='response',command=req['type'],id=req['id'],success=True,data={'commands':[]})
"#,
    );
    fixture.until(|session| !session.has_pending_metadata());
    let ticket = fixture
        .session
        .begin_submission_prompt(&input("gated".into()))
        .unwrap();
    let mut confirmation = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while confirmation.is_none() {
        fixture.session.poll();
        confirmation = fixture.session.take_confirmation(ticket).unwrap();
        assert!(Instant::now() < deadline);
        thread_sleep();
    }
    let running = fixture.session.turn_running();
    std::fs::write(fixture.root.join("finish"), []).unwrap();
    assert!(confirmation.unwrap().is_err());
    assert!(
        running,
        "rejecting the user prompt must preserve the live extension run"
    );
    fixture.until(|session| !session.turn_running());
}

#[test]
fn pi_background_run_end_keeps_the_pending_prompt_live() {
    let mut fixture = Fixture::new(
        r#"
import json, os, sys, time
root = os.path.dirname(__file__)
def emit(value): print(json.dumps(value), flush=True)
for line in sys.stdin:
 request = json.loads(line)
 command = request['type']
 if command == 'prompt':
  emit({'type':'agent_start'})
  emit({'type':'agent_settled'})
  deadline = time.monotonic() + 5
  while not os.path.exists(os.path.join(root, 'release-prompt')):
   if time.monotonic() >= deadline: sys.exit(2)
   time.sleep(.005)
  emit({'type':'agent_start'})
  emit({'type':'response','command':command,'id':request['id'],'success':True,'data':{}})
  emit({'type':'agent_settled'})
 else:
  emit({'type':'response','command':command,'id':request['id'],'success':True,'data':{'commands':[]}})
"#,
    );
    fixture.until(|session| !session.has_pending_metadata());
    fixture.session.send(&input("next input".into())).unwrap();
    fixture.until(|session| session.running.as_ref().unwrap().projection.turn_ended());
    let pending_kept_busy = fixture.session.turn_running();
    std::fs::write(fixture.root.join("release-prompt"), []).unwrap();
    assert!(
        pending_kept_busy,
        "the previous run must not release this input"
    );
    fixture.until(|session| !session.turn_running());
}

#[test]
fn pi_review_owner_reader_failure_keeps_late_handled_and_rejected_prompts_terminal() {
    for success in [true, false] {
        let mut fixture = Fixture::new(
            "import sys,json,os\nfor line in sys.stdin:\n r=json.loads(line)\n if r['type']=='prompt': open(os.path.join(os.path.dirname(__file__),'prompt-seen'),'w').close()\n",
        );
        let ticket = fixture
            .session
            .send_with_ticket(&input("pending".into()))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !fixture.root.join("prompt-seen").exists() {
            fixture.session.poll();
            assert!(Instant::now() < deadline);
            thread_sleep();
        }
        let running = fixture.session.running.as_mut().unwrap();
        let id = format!("velune-pi-{}-{}", ticket.generation, ticket.sequence);
        running.client.test_reader_failure_batch(vec![json!({"type":"response","command":"prompt","id":id,"success":success,"data":{"disposition":"handled"},"error":"late rejection"})]);
        let items = running.client.poll_pi();
        assert!(items.iter().any(|item| matches!(item, PiPortItem::Receipt(receipt) if matches!(receipt.phase, PiReceiptPhase::Outcome(_) | PiReceiptPhase::Rejected(_)))), "real late outcome evidence must survive");
        fixture.session.apply_port_items(items);
        let running = fixture.session.running.as_ref().unwrap();
        assert_eq!(
            running.projection.snapshot.as_ref().unwrap().run_state,
            RunState::Failed
        );
        assert!(
            !running
                .projection
                .snapshot
                .as_ref()
                .unwrap()
                .actions
                .can_send
        );
        assert!(!running.projection.can_sync_history());
        assert!(running.client.pi_cleanup_required());
        assert!(!running.awaiting_prompt());
    }
}
