use super::*;
use velune_application::conversation::EditPlacement;
use velune_application_api::{ComposerContextKey, ComposerInputContent, ComposerInputOperation};

const EDIT: &str = "replacement";
const INPUT_ID: &str = "00000000-0000-4000-8000-000000000001";

impl Peer<'_> {
    fn composer(
        &self,
        operation: ComposerInputOperation,
    ) -> velune_application_api::ComposerInputState {
        let Response::ManageComposerInputs(update) = self
            .execute(Command::ManageComposerInputs { operation })
            .unwrap()
        else {
            panic!("composer response")
        };
        update.state.unwrap()
    }

    pub(super) fn retain(&self, text: &str) {
        let Response::ReadComposerOwner(owner_id) =
            self.execute(Command::ReadComposerOwner).unwrap()
        else {
            panic!("owner")
        };
        self.composer(ComposerInputOperation::Ensure {
            context: ComposerContextKey::Conversation {
                owner_id,
                conversation_id: self.id.clone(),
            },
            input_id: INPUT_ID.into(),
            seed: ComposerInputContent {
                text: text.into(),
                attachments: vec![],
            },
        });
    }

    pub(super) fn check_retained(&self, text: &str) {
        let state = self.composer(ComposerInputOperation::Read {
            since_revision: None,
        });
        assert_eq!(
            state
                .inputs
                .iter()
                .find(|input| input.id == INPUT_ID)
                .unwrap()
                .content
                .text,
            text
        );
    }
}

pub(super) fn texts(snapshot: &DeliveredSnapshot) -> Vec<&str> {
    snapshot
        .transcript_turns
        .iter()
        .map(|turn| {
            let message = snapshot
                .messages
                .iter()
                .find(|m| m.id == turn.user_message_id)
                .unwrap();
            let velune_application::DeliveredBlock::Text { text } = &message.blocks[0] else {
                panic!("user text")
            };
            text.as_str()
        })
        .collect()
}

#[derive(PartialEq)]
pub(super) enum Edit {
    Preflight,
    Accept,
    InterruptRunning,
    ChildStillRunning,
    ObserveHeldReplacement,
    ObserveHeldClose,
    Fork,
    Reject,
    Disconnect,
}
use Edit::*;

fn retain_claude_writer_for_replacement(
    peer: &mut Peer,
    stage: &Edit,
    before: DeliveredSnapshot,
) -> (DeliveredSnapshot, Option<Value>) {
    if peer.runtime.kind != velune_conversation::RuntimeKind::ClaudeCode || *stage != Accept {
        return (before, None);
    }
    let request = peer.start_turn("before replacement");
    peer.signal(Signal::Completed, &request);
    let live = peer.snapshot_when("old Claude writer idle", |s| {
        s.run_state == RunState::Idle && s.transcript_turns.len() == 4
    });
    peer.claude_idle_retained();
    (live, Some(request))
}

pub(super) fn replace(runtime: &Runtime, stage: Edit) {
    let mut peer = Peer::registered_with(runtime, |config| {
        if stage == ObserveHeldClose {
            config["fixture"]["bootstrap"]["initialize"]["agentCapabilities"]["sessionCapabilities"]
                ["close"] = json!({});
        }
    });
    if stage == ObserveHeldReplacement {
        peer.root.touch("observe-held-edit");
    }
    let history = &runtime.history;
    if stage == ObserveHeldClose {
        peer.create();
        for (index, text) in ["first", "selected", "later"].into_iter().enumerate() {
            let sent = peer.send(text);
            let request = peer.prompt(text);
            let mut frames = (runtime.frames)(Signal::Accepted, &request);
            frames[0]["params"]["update"]["content"]["text"] = json!("reply");
            peer.native(frames.remove(0));
            response(sent).unwrap();
            peer.signal(Signal::Completed, &request);
            peer.snapshot_when("old turn ended", |s| {
                s.run_state == RunState::Idle && s.transcript_turns.len() == index + 1
            });
        }
        let prompts = peer.requests(runtime.prompt);
        peer.root.touch(format!("hold-close-{}", prompts[0]["pid"]));
    }
    peer.id = format!("{RUNTIME_ID}:{}", (history.seed)(&peer));
    let before = if stage == ObserveHeldClose {
        peer.snapshot().unwrap()
    } else {
        let Response::OpenConversation(open) = peer
            .execute(Command::OpenConversation {
                runtime_id: RUNTIME_ID.into(),
                conversation_id: peer.id.clone(),
            })
            .unwrap()
        else {
            panic!("history")
        };
        if history.confirm.is_none() {
            open.snapshot.unwrap()
        } else {
            peer.snapshot_when("editable history", |s| {
                s.actions.input_access == velune_application::conversation::InputAccess::Editable
            })
        }
    };
    let (before, retained) = retain_claude_writer_for_replacement(&mut peer, &stage, before);
    let (before, running) = if matches!(stage, InterruptRunning | ChildStillRunning) {
        let request = peer.start_turn("running");
        peer.fence();
        // The native history already contains the latest user input while its
        // turn is still live, as it does when editing an older page on Mac.
        let mut turns: Vec<Value> = serde_json::from_str(&peer.root.read("history")).unwrap();
        if runtime.kind == velune_application::conversation::RuntimeKind::Acp {
            turns.push(json!("running"));
        } else {
            let id = &request["id"];
            turns.push(json!({"id":format!("turn-{id}"),"status":"inProgress","items":[
                {"id":format!("user-{id}"),"type":"userMessage","content":request["params"]["input"]}
            ]}));
        }
        peer.root.write("history", json!(turns).to_string());
        let live = peer.snapshot_when("editable running turn", |s| {
            s.run_state == RunState::Running && s.transcript_turns.len() == 4
        });
        (live, Some(request))
    } else {
        (before, None)
    };
    let target = &before.transcript_turns[1].user_message_id;
    let edit = |placement, expected_revision| Command::EditMessage {
        submission_id: None,
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
        message_id: target.clone(),
        placement,
        target_runtime_id: None,
        expected_revision,
        selection: (runtime.selection)(),
        turn: input(EDIT),
    };
    peer.retain(EDIT);
    let Some(confirm) = history.confirm else {
        assert!(before.follow_up.editable.is_empty());
        for placement in [EditPlacement::InPlace, EditPlacement::Fork] {
            let failure = peer
                .execute(edit(placement, None))
                .err()
                .expect("unsupported edit");
            assert!(failure.message.contains("不能编辑"), "{failure:?}");
        }
        peer.check_retained(EDIT);
        assert_eq!(texts(&peer.snapshot().unwrap()), texts(&before));
        peer.done();
        (history.no_writes)(&peer);
        return;
    };
    let choice = before
        .follow_up
        .editable
        .iter()
        .find(|item| &item.message_id == target)
        .expect("edit target");
    assert!(choice.in_place);
    if stage == Preflight {
        let mut stale = choice.revision.clone().unwrap();
        let last = stale.pop().unwrap();
        stale.push(if last == 'a' { 'b' } else { 'a' });
        let error = peer
            .execute(edit(EditPlacement::InPlace, Some(stale)))
            .err()
            .expect("stale edit");
        assert_eq!(error.code, "edit_history_changed");
        peer.check_retained(EDIT);
        (history.no_writes)(&peer);
        peer.done();
        return;
    }
    let placement = if stage == Fork {
        EditPlacement::Fork
    } else {
        EditPlacement::InPlace
    };
    if runtime.kind == velune_application::conversation::RuntimeKind::Codex166 && stage == Accept {
        // The native retry completes after the editor opened. The selected user
        // and its predecessors are unchanged; rewind must still use its turn ID.
        let mut turns: Vec<Value> = serde_json::from_str(&peer.root.read("history")).unwrap();
        turns.push(json!({"id":"late-retry","status":"completed","items":[
            {"id":"late-answer","type":"agentMessage","text":"retry completed"}
        ]}));
        peer.root.write("history", json!(turns).to_string());
    }
    let result = peer.begin_as("observer", edit(placement, choice.revision.clone()));
    let mut interrupted_session = None;
    if let Some(running) = running {
        let [method] = runtime.stop else {
            panic!("expected one interrupt")
        };
        let interrupt = peer.read(method);
        assert_eq!(interrupt["method"], *method);
        peer.signal(Signal::StopAccepted, &interrupt);
        peer.fence();
        response(peer.begin_as("reader", Command::ReadComposerOwner))
            .expect("the owner remains available while the interrupt settles");
        input::pending(&result);
        assert!(peer.requests("thread/revert").is_empty());
        if stage == ChildStillRunning {
            background::child(&mut peer, "still-running", true);
        }
        peer.signal(Signal::Cancelled, &running);
        if stage == ChildStillRunning {
            let error = response(result).err().expect("active child blocks rewind");
            assert_eq!(error.code, "outstanding_work");
            assert!(peer.requests("thread/revert").is_empty());
            assert_eq!(peer.requests(runtime.prompt).len(), 1);
            peer.check_retained(EDIT);
            background::child(&mut peer, "still-running", false);
            peer.fence();
            peer.done();
            return;
        }
        if runtime.kind == velune_application::conversation::RuntimeKind::Acp {
            interrupted_session = peer.wire.take();
        } else {
            peer.expect_eof();
        }
    }
    if retained.is_some() {
        peer.expect_eof();
    }
    let old_wire = if stage == ObserveHeldClose {
        peer.wire.take()
    } else {
        None
    };
    if stage == Fork {
        (history.fork.unwrap())(&mut peer, &result);
    } else {
        confirm(&mut peer, &result);
    }
    let held_close = old_wire.map(|old_wire| {
        let rebuilt_wire = peer.wire.replace(old_wire).unwrap();
        let close = peer.read("session/close");
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], "session");
        response(peer.begin_as("reader", Command::ReadComposerOwner))
            .expect("another client can read while the old ACP close is held");
        let old_wire = peer.wire.replace(rebuilt_wire).unwrap();
        (old_wire, close)
    });

    let request = (history.replacement)(&mut peer, EDIT);
    if let Some(retained) = retained {
        assert_ne!(request["pid"], retained["pid"]);
        assert_eq!(request["session_id"], retained["session_id"]);
    }
    drop(interrupted_session);
    if let Some((_, close)) = &held_close {
        assert_ne!(request["pid"], close["pid"]);
    }

    peer.foreign_receipt(&request);
    response(peer.begin_as("reader", Command::ReadComposerOwner)).unwrap();
    if stage == Reject || stage == Disconnect {
        if stage == Reject {
            peer.signal(Signal::Rejected, &request);
        } else {
            peer.disconnect();
        }
        let failure = if runtime.kind == velune_application::conversation::RuntimeKind::Acp {
            use velune_application_api::{ContinuationAssociation, ContinuationDispatch};
            let Response::EditMessage(edited) = response(result).unwrap() else {
                panic!("rebuilt edit receipt");
            };
            let receipt = edited
                .continuation
                .expect("association and dispatch phases");
            assert_eq!(receipt.association, ContinuationAssociation::Committed);
            let ContinuationDispatch::Rejected { failure } = receipt.dispatch else {
                panic!("ACP replacement reported accepted without matching receipt");
            };
            failure
        } else {
            response(result)
                .err()
                .expect("C09 replacement reported accepted without matching receipt")
        };
        assert_ne!(failure.code, "message_delivery_accepted", "{failure:?}");
        assert!(!failure.message.is_empty());
        if stage == Disconnect {
            assert_eq!(failure.code, "runtime_operation_indeterminate");
        } else if runtime.kind == velune_application::conversation::RuntimeKind::Acp {
            assert!(failure.message.contains("ACP 明确拒绝输入"), "{failure:?}");
        }
        assert_eq!(
            texts(&peer.snapshot().unwrap()),
            [texts(&before)[0]],
            "C09 history was rewound, replacement not accepted"
        );
        peer.check_retained(EDIT);
        if stage == Reject && runtime.kind == velune_application::conversation::RuntimeKind::Pi {
            // Rejection retires this writer. The process exits before the cleanup reply,
            // which does not necessarily advance the conversation change cursor.
            peer.expect_eof();
        }
    } else {
        input::pending(&result);
        peer.signal(Signal::Accepted, &request);
        let Response::EditMessage(sent) = response(result).unwrap() else {
            panic!("edit response")
        };
        assert_eq!(sent.snapshot.unwrap().conversation.id, peer.id);
        peer.signal(Signal::Echo, &request);
        peer.signal(Signal::Completed, &request);
        let ended = peer.snapshot_when("replacement ended", |s| {
            s.run_state == RunState::Idle && s.transcript_turns.len() >= 2
        });
        assert_eq!(texts(&ended), [texts(&before)[0], EDIT]);
        if stage == Fork {
            assert_ne!(peer.id, before.conversation.id);
            peer.id = before.conversation.id.clone();
            assert_eq!(texts(&peer.snapshot().unwrap()), texts(&before));
        }
    }
    if let Some((old_wire, close)) = held_close {
        assert!(velune_test_support::wait_until(LIMIT, || {
            peer.app.shutdown_impact().unwrap().stopping_work_count == 0
        }));
        let app = peer.app.clone();
        let (send, reply) = mpsc::channel();
        thread::spawn(move || send.send(app.close(false)).unwrap());
        assert!(velune_test_support::wait_until(LIMIT, || {
            peer.requests("session/close")
                .iter()
                .any(|frame| frame["pid"] == request["pid"])
        }));
        let rebuilt_wire = peer.wire.replace(old_wire).unwrap();
        peer.signal(Signal::Rejected, &close);
        peer.expect_eof();
        peer.wire = Some(rebuilt_wire);
        reply.recv_timeout(LIMIT).unwrap().unwrap();
    } else if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode && stage == Accept {
        peer.done_retained();
    } else {
        peer.done();
    }
    let prompts = peer.requests(runtime.prompt);
    assert_eq!(
        prompts
            .iter()
            .filter(|frame| frame.pointer(runtime.text) == request.pointer(runtime.text))
            .count(),
        1
    );
}

#[test]
fn acp_c15_held_native_edit_leaves_owner_responsive() {
    replace(&ACP, ObserveHeldReplacement);
}

#[test]
fn acp_c15_held_close_leaves_owner_responsive() {
    replace(&ACP, ObserveHeldClose);
}

#[test]
fn codex_c09_replacement() {
    replace(&CODEX, Accept);
}
#[test]
fn codex_c09_running_replacement_waits_for_terminal_event() {
    replace(&CODEX, InterruptRunning);
}
#[test]
fn acp_c09_running_replacement_waits_for_terminal_event() {
    replace(&ACP, InterruptRunning);
}
#[test]
fn codex_c09_running_replacement_preserves_history_with_active_child() {
    replace(&CODEX, ChildStillRunning);
}
#[test]
fn pi_c09_replacement() {
    replace(&PI, Accept);
}
#[test]
fn claude_c09_replacement() {
    replace(&CLAUDE, Accept);
}
#[test]
fn acp_c09_replacement() {
    replace(&ACP, Accept);
}
#[test]
fn codex_c09_rejected() {
    replace(&CODEX, Reject);
}
#[test]
fn pi_c09_rejected() {
    replace(&PI, Reject);
}
#[test]
fn claude_c09_lost() {
    replace(&CLAUDE, Disconnect);
}
#[test]
fn acp_c09_rejected() {
    replace(&ACP, Reject);
}

#[test]
fn codex_c09_fork() {
    replace(&CODEX, Fork);
}

#[test]
fn codex_resends_after_attachment_projection_changes() {
    let codex = CODEX;
    let mut peer = Peer::registered(&codex);
    peer.id = format!("{RUNTIME_ID}:{}", (codex.history.seed)(&peer));
    let mut turns: Vec<Value> = serde_json::from_str(&peer.root.read("history")).unwrap();
    turns.truncate(2);
    peer.root.write("history", json!(turns).to_string());
    peer.execute(Command::OpenConversation {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
    })
    .unwrap();

    let file = peer.root.write("report.txt", "synthetic report");
    let image = peer.root.write("image.png", b"\x89PNG\r\n\x1a\nsynthetic");
    let mut attached = input("selected");
    attached.attachments = vec![
        file.to_string_lossy().into_owned(),
        image.to_string_lossy().into_owned(),
    ];
    let sent = peer.send_input(attached.clone());
    let request = peer.read("attachment input");
    assert_eq!(request["method"], "turn/start");
    assert_eq!(request["params"]["input"][1]["type"], "localImage");
    peer.signal(Signal::Accepted, &request);
    response(sent).unwrap();
    peer.signal(Signal::Echo, &request);
    peer.signal(Signal::Completed, &request);
    let before = peer.snapshot_when("live attachment input", |s| {
        s.run_state == RunState::Idle && s.transcript_turns.len() == 2
    });
    let target = before
        .transcript_turns
        .last()
        .unwrap()
        .user_message_id
        .clone();
    let revision = before
        .follow_up
        .editable
        .iter()
        .find(|choice| choice.message_id == target)
        .unwrap()
        .revision
        .clone();
    let turn = format!("turn-{}", request["id"]);
    turns.push(json!({"id":turn,"status":"completed","items":[
        {"id":target,"type":"userMessage","content":[
            {"type":"image","url":"data:image/png;base64,iVBORw0KGgpzeW50aGV0aWM="},
            {"type":"text","text":"selected\n\n附件：\n- /native/report.txt"}
        ]}
    ]}));
    peer.root.write("history", json!(turns).to_string());
    let result = peer.begin(Command::EditMessage {
        submission_id: None,
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
        message_id: target,
        placement: EditPlacement::InPlace,
        target_runtime_id: None,
        expected_revision: revision,
        selection: (CODEX.selection)(),
        turn: attached,
    });
    match result.recv_timeout(Duration::from_millis(500)) {
        Ok(Err(error)) => panic!("edit rejected before native rewind: {error:?}"),
        Ok(Ok(_)) => panic!("edit settled before native rewind"),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        Err(error) => panic!("edit response unavailable: {error}"),
    }
    peer.expect_eof();
    let rewind = peer.read("thread/revert");
    assert_eq!(rewind["method"], "thread/revert");
    assert_eq!(rewind["params"]["beforeTurnId"], turn);
    peer.native(json!({"id":rewind["id"],"result":{"thread":{"id":runtime::THREAD}}}));
    let resend = peer.read("attachment resend");
    assert_eq!(resend["method"], "turn/start");
    assert_eq!(resend["params"]["input"][1]["type"], "localImage");
    peer.signal(Signal::Accepted, &resend);
    response(result).unwrap();
    peer.signal(Signal::Echo, &resend);
    peer.signal(Signal::Completed, &resend);
    peer.snapshot_when("resend ended", |s| s.run_state == RunState::Idle);
    peer.done();
}
