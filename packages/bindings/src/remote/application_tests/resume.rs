//! Simulate the runtime only. The endpoints, trust store, reconnect, request
//! dispatch, transcript codec and public application calls are real.
use super::*;
use std::time::Instant;
use velune_application_api::{
    conversation::{InteractionKind, InteractionOption, RunState, RuntimeInteraction},
    transcript_wire::FULL_SNAPSHOT,
};

const RUNTIME: &str = "runtime";
const CHAT: &str = "runtime:chat";
const START: TranscriptCursor = TranscriptCursor {
    generation: 1,
    sequence: 1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Away {
    Quiet,
    Append,
    Finished,
    Approval,
    AnsweredElsewhere,
}

pub(super) struct Window {
    cache: transcript::Cache,
    before: DeliveredSnapshot,
    after: DeliveredSnapshot,
    replies: Vec<(TranscriptCursor, Response)>,
    actions: Vec<Instant>,
}

impl Window {
    fn new(away: Away) -> Self {
        let mut before = transcript::tests::snapshot(START, 96);
        before.stop_target = Some("turn-1".into());
        let approval = RuntimeInteraction {
            source: None,
            id: "approval-1".into(),
            tool_id: None,
            kind: InteractionKind::Approval {
                mode: Default::default(),
                title: "生成报告".into(),
                detail: "将报告保存到临时目录".into(),
                options: vec![InteractionOption {
                    id: "once".into(),
                    label: "允许一次".into(),
                    approval_kind: None,
                }],
            },
        };
        let mut after = before.clone();
        if away != Away::Quiet {
            after.cursor.sequence += 1;
        }
        match away {
            Away::Append | Away::Finished => {
                let last = after.messages.last_mut().unwrap();
                let DeliveredBlock::Text { text } = &mut last.blocks[0] else {
                    unreachable!()
                };
                text.push_str("已写入 3 项");
                last.stamp += 1;
                if away == Away::Finished {
                    last.completed = true;
                    after.run_state = RunState::Idle;
                    after.stop_target = None;
                    after.actions.can_cancel = false;
                }
            }
            Away::Approval => after.pending_interactions.push(approval),
            Away::AnsweredElsewhere => before.pending_interactions.push(approval),
            Away::Quiet => {}
        }
        Self {
            cache: transcript::Cache::default(),
            before,
            after,
            replies: vec![],
            actions: vec![],
        }
    }

    fn result(snapshot: DeliveredSnapshot) -> SnapshotResult {
        SnapshotResult {
            snapshot: Some(snapshot),
            composer_target_basis: None,
            submitted_message_id: None,
            submission_receipt: None,
            continuation: None,
        }
    }

    pub(super) fn execute(
        &mut self,
        context: velune_remote::RequestContext,
        mut command: Command,
    ) -> Response {
        let view = transcript::View::Host(ClientViewId(format!(
            "{}:{}",
            context.peer_id, context.view.0
        )));
        let exchange = transcript::Exchange::prepare(&self.cache, &view, &mut command, false);
        match command {
            Command::ReadConversation { .. } => {
                let reply = Response::ReadConversation(Self::result(self.before.clone()));
                exchange.encode(&mut self.cache, reply).unwrap()
            }
            Command::AwaitChanges { conversations, .. } => {
                let watch = &conversations[0];
                let mut snapshot = self.after.clone();
                let mut changes = Vec::new();
                if watch.since != snapshot.cursor {
                    if watch.since == START {
                        snapshot.base = Some(START);
                        snapshot.messages.retain(|message| message.stamp != 1);
                    } else {
                        assert_eq!(watch.since, FULL_SNAPSHOT);
                    }
                    changes.push(ConversationChange {
                        observation: None,
                        runtime_id: watch.runtime_id.clone(),
                        conversation_id: watch.conversation_id.clone(),
                        since: watch.since,
                        update: SnapshotUpdate::Changed { snapshot },
                    });
                }
                let reply = Response::AwaitChanges(ChangeNotice {
                    list: 2,
                    composer: 1,
                    conversations: changes,
                    topics: vec![],
                });
                let wire = exchange.encode(&mut self.cache, reply).unwrap();
                self.replies.push((watch.since, wire.clone()));
                wire
            }
            Command::ReplyRuntimeInteraction {
                interaction_id,
                reply,
                ..
            } => {
                assert_eq!(interaction_id, self.after.pending_interactions[0].id);
                assert!(
                    matches!(reply, RuntimeInteractionReply::Decision { option_id } if option_id == "once")
                );
                self.actions.push(Instant::now());
                self.after.pending_interactions.clear();
                self.after.cursor.sequence += 1;
                Response::ReplyRuntimeInteraction(Self::result(self.after.clone()))
            }
            Command::CancelObservedTurn { turn_id, .. } => {
                assert_eq!(Some(turn_id), self.after.stop_target);
                self.actions.push(Instant::now());
                self.after.run_state = RunState::Stopping;
                self.after.cursor.sequence += 1;
                Response::Cancel(Self::result(self.after.clone()))
            }
            _ => panic!("unexpected command {:?}", command.kind()),
        }
    }
}

fn check_action(app: &VeluneApplication, current: &DeliveredSnapshot, away: Away) {
    match away {
        Away::Approval => {
            let pending = &current.pending_interactions[0];
            let InteractionKind::Approval { options, .. } = &pending.kind else {
                panic!()
            };
            let result = app
                .reply_runtime_interaction(
                    RUNTIME.into(),
                    CHAT.into(),
                    pending.id.clone(),
                    RuntimeInteractionReply::Decision {
                        option_id: options[0].id.clone(),
                    },
                )
                .unwrap();
            let next = result.snapshot.unwrap();
            assert!(next.pending_interactions.is_empty());
            assert_eq!(next.run_state, RunState::Running);
        }
        Away::Append => {
            let result = app
                .cancel_observed_turn(
                    RUNTIME.into(),
                    CHAT.into(),
                    current.stop_target.clone().unwrap(),
                )
                .unwrap();
            assert_eq!(result.snapshot.unwrap().run_state, RunState::Stopping);
        }
        _ => {}
    }
}

#[test]
fn returning_to_a_live_host_after_endpoint_shutdown() {
    exercise([false, true]);
}

#[test]
#[ignore = "paired timing comparison, run alone on an idle host"]
fn compare_endpoint_resume() {
    for _ in 0..3 {
        exercise([false, true]);
        exercise([true, false]);
    }
}

fn exercise(order: [bool; 2]) {
    let mut fixture = Fixture::new();
    drop(fixture.connect());
    let host = fixture.host.descriptor().unwrap().endpoint_id;
    let cache = VeluneTranscriptCache::new();
    for away in [
        Away::Quiet,
        Away::Append,
        Away::Finished,
        Away::Approval,
        Away::AnsweredElsewhere,
    ] {
        let mut sizes = [0; 2];
        for reuse in order {
            let view = format!("window-{away:?}-{reuse}");
            let window = Window::new(away);
            let expected = window.after.clone();
            fixture.handler.0.lock().unwrap().window = Some(window);
            let connect = |client: &VeluneRemoteEndpoint| {
                if reuse {
                    client.connect_with_transcript_cache(host.clone(), view.clone(), cache.clone())
                } else {
                    client.connect(host.clone(), view.clone())
                }
                .unwrap()
            };
            let initial = connect(&fixture.client);
            let mut rendered = initial
                .read_conversation(RUNTIME.into(), CHAT.into())
                .unwrap()
                .snapshot
                .unwrap();
            drop(initial);
            fixture.client.shutdown().unwrap();

            let start = Instant::now();
            fixture.client =
                VeluneRemoteEndpoint::open(endpoint_options(&fixture._state, "client"), None)
                    .unwrap();
            let app = connect(&fixture.client);
            let ready = start.elapsed();
            let watch = ConversationWatch {
                observation_cursor: 0,
                runtime_id: RUNTIME.into(),
                conversation_id: CHAT.into(),
                since: rendered.cursor,
            };
            let notice = app
                .await_changes(Some(0), Some(0), vec![watch], 2500)
                .unwrap();
            let elapsed = start.elapsed();
            if let Some(change) = notice.conversations.into_iter().next() {
                assert_eq!(change.since, rendered.cursor);
                let SnapshotUpdate::Changed { mut snapshot } = change.update else {
                    panic!()
                };
                if let Some(base) = snapshot.base {
                    assert_eq!(base, rendered.cursor);
                    for message in snapshot.messages {
                        let previous = rendered
                            .messages
                            .iter_mut()
                            .find(|m| m.id == message.id)
                            .unwrap();
                        *previous = message;
                    }
                    snapshot.messages = rendered.messages;
                    snapshot.base = None;
                }
                rendered = snapshot;
            }
            assert_eq!(
                serde_json::to_value(&rendered).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
            let action = Instant::now();
            check_action(&app, &rendered, away);
            let action_elapsed = action.elapsed();
            let state = fixture.handler.0.lock().unwrap();
            let window = state.window.as_ref().unwrap();
            assert_eq!(window.replies.len(), 1);
            let (since, response) = &window.replies[0];
            let bytes = serde_json::to_vec(response).unwrap().len();
            sizes[usize::from(reuse)] = bytes;
            assert_eq!(*since, if reuse { START } else { FULL_SNAPSHOT });
            assert_eq!(
                window.actions.len(),
                usize::from(matches!(away, Away::Approval | Away::Append))
            );
            let accepted = window
                .actions
                .first()
                .map_or(0, |time| time.duration_since(action).as_micros());
            println!(
                "RESUME {away:?} cache={reuse} ready_us={} read_us={} total_us={} bytes={bytes} accept_us={accepted} action_us={}",
                ready.as_micros(),
                (elapsed - ready).as_micros(),
                elapsed.as_micros(),
                action_elapsed.as_micros()
            );
        }
        assert!(
            sizes[1] < sizes[0] / 10,
            "{away:?} retransmitted history: {sizes:?}"
        );
    }
}
