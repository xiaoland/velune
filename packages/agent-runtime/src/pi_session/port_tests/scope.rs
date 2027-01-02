use super::*;

#[test]
fn pi_review_scope_transition_fences_old_prompt_until_owner_confirmation() {
    for command in ["fork", "new_session"] {
        for buffered in [true, false] {
            let mut fixture = Fixture::new(
                r#"
import json,sys,os,select
root=os.path.dirname(__file__); pending=None; buffer=b''
def emit(v): print(json.dumps(v),flush=True)
while True:
 if pending and os.path.exists(os.path.join(root,'release')):
  emit({'type':'response','id':pending['id'],'command':pending['type'],'success':True,'data':{}})
  pending=None
  open(os.path.join(root,'response-sent'),'w').close()
 ready,_,_=select.select([sys.stdin],[],[],.005)
 if not ready: continue
 chunk=os.read(0,65536)
 if not chunk: break
 buffer+=chunk
 while b'\n' in buffer:
  line,buffer=buffer.split(b'\n',1)
  r=json.loads(line); c=r['type']
  with open(os.path.join(root,'requests'),'a') as f: f.write(json.dumps(r)+'\n')
  if c in ['fork','new_session']:
   pending=r;open(os.path.join(root,'transition-seen'),'w').close();continue
  emit({'type':'response','id':r['id'],'command':c,'success':True,'data':{'commands':[],'disposition':'handled'}})
"#,
            );
            match command {
                "fork" => fixture
                    .session
                    .branch("entry", EditPlacement::Fork)
                    .unwrap(),
                _ => fixture.session.new_session().unwrap(),
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while !fixture.root.join("transition-seen").exists() {
                fixture.session.poll();
                assert!(Instant::now() < deadline);
                thread_sleep();
            }
            assert!(matches!(
                fixture.session.compact(),
                Err(Error::ScopeTransitionBusy)
            ));
            assert!(
                !fixture.session.turn_running(),
                "NotAdmitted compact must not publish compacting state"
            );
            assert!(
                !fixture
                    .session
                    .running
                    .as_ref()
                    .unwrap()
                    .pending
                    .values()
                    .any(|action| matches!(action, PendingAction::Control)),
                "NotAdmitted compact must not retain a pending action"
            );
            fixture.session.cancel().unwrap();
            while !std::fs::read_to_string(fixture.root.join("requests"))
                .unwrap()
                .contains("abort")
            {
                fixture.session.poll();
                assert!(Instant::now() < deadline);
                thread_sleep();
            }
            for _ in 0..3 {
                fixture.session.poll();
                thread_sleep();
            }
            if buffered {
                std::fs::write(fixture.root.join("release"), b"release").unwrap();
                while !fixture.root.join("response-sent").exists() {
                    assert!(Instant::now() < deadline);
                    thread_sleep();
                }
            }
            let running = fixture.session.running.as_mut().unwrap();
            let old = running
                .client
                .enqueue_pi(PiOperation::Prompt(input("old-leaf".into())), None)
                .unwrap();
            let mut not_sent = false;
            for _ in 0..3 {
                let items = fixture.session.running.as_mut().unwrap().client.poll_pi();
                not_sent |= items.iter().any(|item|matches!(item,PiPortItem::Receipt(receipt) if receipt.ticket==old && receipt.phase==PiReceiptPhase::NotSent));
                fixture.session.apply_port_items(items);
                thread_sleep();
            }
            if !buffered {
                std::fs::write(fixture.root.join("release"), b"release").unwrap();
            }
            while fixture
                .session
                .running
                .as_ref()
                .unwrap()
                .client
                .pi_session_generation()
                == Some(old.session_generation)
                || !not_sent
            {
                let items = fixture.session.running.as_mut().unwrap().client.poll_pi();
                not_sent |= items.iter().any(|item|matches!(item,PiPortItem::Receipt(receipt) if receipt.ticket==old && receipt.phase==PiReceiptPhase::NotSent));
                fixture.session.apply_port_items(items);
                assert!(
                    Instant::now() < deadline,
                    "scope response must settle without dispatching old input"
                );
                thread_sleep();
            }
            fixture.session.send(&input("new-leaf".into())).unwrap();
            fixture.until(|session| !session.turn_running());
            let requests = std::fs::read_to_string(fixture.root.join("requests")).unwrap();
            assert!(
                !requests.contains("old-leaf"),
                "old-scope prompt reached native leaf: {requests}"
            );
            assert!(requests.contains("new-leaf"));
            assert!(!requests.contains("compact"));
            assert!(requests.find("clear_queue").unwrap() < requests.find("abort").unwrap());
            fixture.session.compact().unwrap();
            fixture.until(|session| !session.turn_running());
            assert!(
                std::fs::read_to_string(fixture.root.join("requests"))
                    .unwrap()
                    .contains("compact")
            );
        }
    }
}

#[test]
fn pi_review_owner_install_rechecks_deadline_after_port_observed_native_outcome() {
    let mut fixture = Fixture::new(
        r#"
import sys,json
for line in sys.stdin:
 r=json.loads(line)
 print(json.dumps({'type':'response','command':r['type'],'id':r['id'],'success':True,'data':{'commands':[],'disposition':'handled'}}),flush=True)
"#,
    );
    fixture.until(|session| !session.has_pending_metadata());
    let deadline = Instant::now() + Duration::from_millis(150);
    let running = fixture.session.running.as_mut().unwrap();
    let ticket = running
        .client
        .enqueue_pi(
            PiOperation::Prompt(input("deadline".into())),
            Some(deadline),
        )
        .unwrap();
    running.pending.insert(ticket, PendingAction::Prompt);
    running.projection.begin_turn();
    let mut items = Vec::new();
    loop {
        items.extend(fixture.session.running.as_mut().unwrap().client.poll_pi());
        if items.iter().any(|item|matches!(item,PiPortItem::Receipt(receipt) if receipt.ticket==ticket && matches!(receipt.phase,PiReceiptPhase::Outcome(_)))) { break; }
        assert!(Instant::now() < deadline);
        thread_sleep();
    }
    std::thread::sleep(
        deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
    );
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
}

#[test]
fn pi_review_owner_rejected_scope_transition_preserves_original_leaf_and_prompt() {
    for command in ["fork", "new_session"] {
        let mut fixture = Fixture::new(
            r#"
import sys,json,os
for line in sys.stdin:
 r=json.loads(line);c=r['type']
 with open(os.path.join(os.path.dirname(__file__),'requests'),'a') as f:f.write(json.dumps(r)+'\n')
 print(json.dumps({'type':'response','command':c,'id':r['id'],'success':c not in ['fork','new_session'],'error':'scope rejected','data':{'commands':[],'disposition':'handled'}}),flush=True)
"#,
        );
        match command {
            "fork" => fixture
                .session
                .branch("entry", EditPlacement::Fork)
                .unwrap(),
            _ => fixture.session.new_session().unwrap(),
        }
        let ticket = fixture
            .session
            .running
            .as_mut()
            .unwrap()
            .client
            .enqueue_pi(PiOperation::Prompt(input("original-leaf".into())), None)
            .unwrap();
        let requests_path = fixture.root.join("requests");
        fixture.until(|session| {
            !session
                .running
                .as_ref()
                .unwrap()
                .pending
                .values()
                .any(|action| matches!(action, PendingAction::Branch))
                && std::fs::read_to_string(&requests_path)
                    .unwrap_or_default()
                    .contains("original-leaf")
        });
        assert_eq!(
            fixture
                .session
                .running
                .as_ref()
                .unwrap()
                .client
                .pi_session_generation(),
            Some(ticket.session_generation)
        );
        assert!(
            !fixture
                .session
                .running
                .as_ref()
                .unwrap()
                .client
                .pi_cleanup_required()
        );
        fixture
            .session
            .send(&input("still-original".into()))
            .unwrap();
        fixture.until(|session| !session.turn_running());
        assert!(
            std::fs::read_to_string(requests_path)
                .unwrap()
                .contains("still-original")
        );
    }
}

fn old_scope_deadline_after_branch_confirmation(operation_event: bool) {
    let mut fixture = Fixture::new(
        r#"
import sys,json,os
old_query=None
def emit(value): print(json.dumps(value),flush=True)
def response(request,data):
 emit({'type':'response','command':request['type'],'id':request['id'],'success':True,'data':data})
for line in sys.stdin:
 request=json.loads(line); command=request['type']; message=request.get('message','')
 with open(os.path.join(os.path.dirname(__file__),'requests'),'a') as output:
  output.write(json.dumps(request)+'\n')
 if command=='get_state' or message.startswith('/velune-projection-sync '):
  old_query=request
  continue
 if command=='fork':
  response(request,{})
  response(old_query,{'disposition':'handled','sessionName':'old-query-title'})
  old_query=None
  continue
 if message.startswith('/velune-background-work '):
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1',
        'statusText':json.dumps({'version':1,'kind':'snapshot','tasks':[]})})
 response(request,{'commands':[],'disposition':'handled'})
"#,
    );
    fixture.until(|session| !session.has_pending_metadata());
    let deadline = Instant::now() + Duration::from_secs(1);
    let running = fixture.session.running.as_mut().unwrap();
    let old = running
        .client
        .enqueue_pi(
            if operation_event {
                PiOperation::ProjectionSync
            } else {
                PiOperation::GetState
            },
            Some(deadline),
        )
        .unwrap();
    running
        .pending
        .insert(old, PendingAction::Rename("old-query-title".into()));
    fixture
        .session
        .branch("entry", EditPlacement::Fork)
        .unwrap();
    let branch = *fixture
        .session
        .running
        .as_ref()
        .unwrap()
        .pending
        .iter()
        .find(|(_, action)| matches!(action, PendingAction::Branch))
        .unwrap()
        .0;
    let mut collected = Vec::new();
    loop {
        collected.extend(fixture.session.running.as_mut().unwrap().client.poll_pi());
        let has_old = collected.iter().any(|item| {
            matches!(item, PiPortItem::Receipt(receipt)
            if receipt.ticket == old && matches!(receipt.phase, PiReceiptPhase::Accepted(_)))
        });
        let has_branch = collected.iter().any(|item| {
            matches!(item, PiPortItem::Receipt(receipt)
            if receipt.ticket == branch && matches!(receipt.phase, PiReceiptPhase::Accepted(_)))
        });
        assert!(
            Instant::now() < deadline,
            "native-response-before-D precondition"
        );
        if has_old && has_branch {
            break;
        }
        thread_sleep();
    }
    let old_receipt = collected
        .iter()
        .find_map(|item| match item {
            PiPortItem::Receipt(receipt)
                if receipt.ticket == old
                    && matches!(receipt.phase, PiReceiptPhase::Accepted(_)) =>
            {
                Some(receipt.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(old_receipt.deadline, Some(deadline));
    assert!(
        matches!(&old_receipt.phase, PiReceiptPhase::Accepted(value) if value["data"]["sessionName"] == "old-query-title")
    );
    let branch_position = collected
        .iter()
        .position(|item| {
            matches!(item, PiPortItem::Receipt(receipt)
        if receipt.ticket == branch && matches!(receipt.phase, PiReceiptPhase::Accepted(_)))
        })
        .unwrap();
    let old_position = collected
        .iter()
        .position(|item| {
            matches!(item, PiPortItem::Receipt(receipt)
        if receipt.ticket == old && matches!(receipt.phase, PiReceiptPhase::Accepted(_)))
        })
        .unwrap();
    assert!(
        branch_position < old_position,
        "real wire facts must have branch-first order"
    );
    let (old_items, branch_items): (Vec<_>, Vec<_>) =
        collected.into_iter().partition(|item| match item {
            PiPortItem::Receipt(receipt) => receipt.ticket == old,
            PiPortItem::OperationEvent { ticket, .. } => *ticket == old,
            _ => false,
        });
    fixture.session.apply_port_items(branch_items);
    assert_eq!(
        fixture
            .session
            .running
            .as_ref()
            .unwrap()
            .client
            .pi_session_generation(),
        Some(old.session_generation + 1)
    );
    assert!(
        !fixture
            .session
            .running
            .as_ref()
            .unwrap()
            .client
            .pi_cleanup_required()
    );
    assert!(
        !fixture
            .session
            .running
            .as_ref()
            .unwrap()
            .pending
            .contains_key(&old)
    );
    fixture
        .session
        .send(&input("new-scope-work".into()))
        .unwrap();
    let admitted_at = Instant::now();
    let running = fixture.session.running.as_ref().unwrap();
    let new_ticket = *running
        .pending
        .iter()
        .find(|(_, action)| matches!(action, PendingAction::Prompt))
        .unwrap()
        .0;
    assert_eq!(new_ticket.session_generation, old.session_generation + 1);
    let revision = running.projection.snapshot.as_ref().unwrap().revision;
    let conversation = running
        .projection
        .snapshot
        .as_ref()
        .unwrap()
        .conversation
        .id
        .clone();
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    assert!(Instant::now() >= deadline);
    assert!(
        Instant::now().duration_since(admitted_at) < Duration::from_secs(2),
        "current queued work must still be inside its independent 3s write budget"
    );
    let install: Vec<_> = old_items
        .into_iter()
        .filter(|item| match item {
            PiPortItem::OperationEvent { .. } => operation_event,
            PiPortItem::Receipt(receipt) => {
                !operation_event && matches!(receipt.phase, PiReceiptPhase::Accepted(_))
            }
            _ => false,
        })
        .collect();
    assert_eq!(install.len(), 1);
    fixture.session.apply_port_items(install);
    let running = fixture.session.running.as_ref().unwrap();
    assert!(
        !running.client.pi_cleanup_required(),
        "an expired old-scope item must not poison the current owner"
    );
    assert!(running.projection.can_sync_history());
    assert_eq!(
        running.projection.snapshot.as_ref().unwrap().run_state,
        RunState::Running
    );
    assert_eq!(
        running.projection.snapshot.as_ref().unwrap().revision,
        revision,
        "old query outcome must not install into the new projection"
    );
    assert_eq!(
        running
            .projection
            .snapshot
            .as_ref()
            .unwrap()
            .conversation
            .id,
        conversation
    );
    assert!(running.pending.contains_key(&new_ticket));
    assert!(
        matches!(&old_receipt.phase, PiReceiptPhase::Accepted(value)
        if value["data"]["sessionName"] == "old-query-title"),
        "old native evidence remains observable"
    );
    if operation_event {
        fixture
            .session
            .apply_port_items(vec![PiPortItem::Receipt(old_receipt)]);
    }
    fixture.until(|session| !session.turn_running() && !session.has_pending_metadata());
    assert!(
        !fixture
            .session
            .running
            .as_ref()
            .unwrap()
            .client
            .pi_cleanup_required()
    );
    let requests = std::fs::read_to_string(fixture.root.join("requests")).unwrap();
    assert_eq!(
        requests
            .lines()
            .filter(
                |line| serde_json::from_str::<Value>(line).unwrap()["message"] == "new-scope-work"
            )
            .count(),
        1,
        "new-scope queued work must survive and complete exactly once"
    );
}

#[test]
fn pi_review_old_scope_receipt_deadline_does_not_poison_new_owner() {
    old_scope_deadline_after_branch_confirmation(false);
}

#[test]
fn pi_review_old_scope_operation_event_deadline_does_not_poison_new_owner() {
    old_scope_deadline_after_branch_confirmation(true);
}

#[test]
fn expired_history_snapshot_cannot_replace_the_current_projection() {
    let mut fixture = Fixture::new("import sys\nfor line in sys.stdin: pass\n");
    let request = HistoryRequest {
        runtime_id: "pi".into(),
        model_record_key: None,
        snapshot: HistorySnapshot::Awaiting,
        preserve_title: false,
        deadline: None,
    };
    let error = fixture
        .session
        .install_history(
            request,
            json!({"nativeSession":{"sessionFile":"late.jsonl"},"data":{"messages":[]}}),
            Some(Instant::now() - Duration::from_millis(1)),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        Error::Transport(detail) if detail.contains("deadline expired before owner installation")
    ));
    assert_eq!(
        fixture.session.snapshot().unwrap().conversation.id,
        "pi:synthetic"
    );
}
