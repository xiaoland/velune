use super::*;
use std::collections::HashMap;
use velune_application_api::{
    ConversationUsage, ConversationWatch, DeliveredBlock, DeliveredMessage, SnapshotResult,
    conversation::{
        EditableMessage, MessageRole, TranscriptBlockRange, TranscriptItem, TranscriptSummaryPart,
        TranscriptToolGroup, TranscriptWorkStep,
    },
};

fn cursor(generation: u64, sequence: u64) -> TranscriptCursor {
    TranscriptCursor {
        generation,
        sequence,
    }
}

pub(in crate::remote) fn snapshot(at: TranscriptCursor, entries: usize) -> DeliveredSnapshot {
    let messages: Vec<_> = (0..entries)
        .map(|index| DeliveredMessage {
            stamp: 1,
            delivery: None,
            completed: index + 1 != entries,
            id: format!("message-{index}"),
            role: MessageRole::Assistant,
            timestamp_unix_ms: Some(123),
            blocks: vec![DeliveredBlock::Text {
                text: "基准正文".repeat(200),
            }],
        })
        .collect();
    let message_ids: Vec<_> = messages.iter().map(|message| message.id.clone()).collect();
    let items: Vec<_> = message_ids
        .iter()
        .map(|id| TranscriptItem::Message {
            id: id.clone(),
            message_id: id.clone(),
        })
        .collect();
    let mut snapshot: DeliveredSnapshot = serde_json::from_value(serde_json::json!({
        "cursor": at, "base": null, "messageIds": message_ids, "messages": messages,
        "conversation": {"id":"runtime:chat", "title":{"source":"untitled"}, "runtimeId":"runtime"},
        "contextRuntimeId":"runtime", "runState":"running", "transcriptTurns":[],
        "usage": ConversationUsage::default(), "transcriptItems":items, "transcriptOutline":[],
        "transcriptMessageIdentities":[], "messageIdentityConfirmations":[],
        "pendingInteractions":[], "actions":{"canSend":true,"canCancel":true,"canSwitch":false},
        "followUp":{"queue":[],"canSteer":false,"canResume":false,"canCompact":false,"editable":[]},
        "subAgents":[], "collaborators":[]
    }))
    .expect("valid delivered snapshot");
    snapshot.can_read_working_changes = true;
    snapshot
}

#[test]
fn transcript_tool_group_append_sends_only_the_new_call_and_summary() {
    fn transfer(calls: usize) -> usize {
        let range = |id: String| TranscriptBlockRange {
            message_id: "message-1".into(),
            id,
            start: 0,
            end: 1,
        };
        let group = TranscriptToolGroup {
            id: "tools:previous-0".into(),
            calls: (0..calls).map(|i| range(format!("previous-{i}"))).collect(),
            summary: vec![],
            active_call_ids: vec![],
            active_title: None,
            failed: 0,
            declined: 0,
            waiting_approval: 0,
            interrupted: 0,
            edits: vec![],
        };
        let mut initial = snapshot(cursor(1, 1), 2);
        initial.transcript_turns.push(
            serde_json::from_value(serde_json::json!({
                "id": "turn:message-0", "userMessageId": "message-0",
                "isRunning": true, "segments": [{"id":"turn-1", "workMessageIds": ["message-1"], "workStatus": [], "live": null, "reply": null, "isRunning": true, "showsTurnDetails": true,
                "workSteps": [TranscriptWorkStep::ToolGroup { group }]}]
            }))
            .unwrap(),
        );
        let (mut host, mut controller) = (Cache::default(), Cache::default());
        seed(&mut host, &mut controller, &initial);
        let (peer, owner, _) = request(&host, &controller, initial.cursor);
        let mut update = initial.clone();
        update.base = Some(initial.cursor);
        update.cursor.sequence += 1;
        update.messages.clear();
        let TranscriptWorkStep::ToolGroup { group } =
            &mut update.transcript_turns[0].segments[0].work_steps[0]
        else {
            unreachable!()
        };
        group.calls.push(range("live-call".into()));
        group.active_title = Some("command tail".into());
        group.summary.push(TranscriptSummaryPart::new(
            "正在运行 · {value}",
            ["command tail".into()],
        ));
        let wire = delivery(&mut host, owner, update.clone());
        let Response::AwaitRemoteChanges(notice) = &wire else {
            panic!("missing transcript wire notice")
        };
        let WireUpdate::Delta(delta) = &notice.conversations[0].update else {
            panic!("tool group append requires a delta")
        };
        let bytes = serde_json::to_vec(delta).unwrap().len();
        let SnapshotUpdate::Changed { snapshot } = received(&mut controller, peer, wire).update
        else {
            panic!("missing appended tool group")
        };
        assert_eq!(snapshot.transcript_turns, update.transcript_turns);
        bytes
    }
    assert!(transfer(2_000) <= transfer(2) + 8);
}

fn view() -> View {
    View::Host(ClientViewId("device:view".into()))
}

fn seed(host: &mut Cache, controller: &mut Cache, snapshot: &DeliveredSnapshot) {
    let mut command = Command::ReadConversation {
        runtime_id: "runtime".into(),
        conversation_id: "runtime:chat".into(),
    };
    let request = Exchange::prepare(controller, &view(), &mut command, false);
    let host_request = Exchange::prepare(host, &view(), &mut command, false);
    let response = Response::ReadConversation(SnapshotResult {
        snapshot: Some(snapshot.clone()),
        composer_target_basis: None,
        submitted_message_id: None,
        submission_receipt: None,
        continuation: None,
    });
    let sent = host_request.encode(host, response).unwrap();
    request.decode(controller, sent).unwrap();
}

fn request(
    host: &Cache,
    controller: &Cache,
    since: TranscriptCursor,
) -> (Exchange, Exchange, TranscriptCursor) {
    let mut command = Command::AwaitChanges {
        list: Some(9),
        composer: Some(2),
        conversations: vec![ConversationWatch {
            observation_cursor: 0,
            runtime_id: "runtime".into(),
            conversation_id: "runtime:chat".into(),
            since,
        }],
        topics: vec![],
        wait_ms: 2500,
    };
    let peer = Exchange::prepare(controller, &view(), &mut command, false);
    let owner = Exchange::prepare(host, &view(), &mut command, false);
    let Command::AwaitChanges { conversations, .. } = command else {
        unreachable!()
    };
    (peer, owner, conversations[0].since)
}

fn delivery(host: &mut Cache, request: Exchange, snapshot: DeliveredSnapshot) -> Response {
    let since = request.watches[0].sent;
    let event = Response::AwaitChanges(ChangeNotice {
        list: 10,
        composer: 2,
        topics: Vec::new(),
        conversations: vec![ConversationChange {
            observation: None,
            runtime_id: "runtime".into(),
            conversation_id: "runtime:chat".into(),
            since,
            update: SnapshotUpdate::Changed { snapshot },
        }],
    });
    let wire = request.encode(host, event).unwrap();
    serde_json::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap()
}

fn received(controller: &mut Cache, request: Exchange, response: Response) -> ConversationChange {
    let Response::AwaitChanges(mut notice) = request.decode(controller, response).unwrap() else {
        panic!("binding expects an ordinary notice");
    };
    assert_eq!(notice.list, 10);
    assert_eq!(notice.composer, 2);
    notice.conversations.remove(0)
}

#[test]
fn observation_transitions_round_trip_without_transcript_changes() {
    use velune_application_api::{ConversationObservation, Failure, FailureClass};

    let initial = snapshot(cursor(1, 1), 2);
    let (mut host, mut controller) = (Cache::default(), Cache::default());
    seed(&mut host, &mut controller, &initial);
    let failure = Failure::new(FailureClass::Unavailable, "history timeout").with_code("timeout");
    for (observation_cursor, failure) in [(1, Some(failure)), (2, None)] {
        let (peer, owner, since) = request(&host, &controller, initial.cursor);
        let observation = ConversationObservation {
            cursor: observation_cursor,
            failure,
        };
        let response = Response::AwaitChanges(ChangeNotice {
            list: 10,
            composer: 2,
            topics: Vec::new(),
            conversations: vec![ConversationChange {
                runtime_id: "runtime".into(),
                conversation_id: "runtime:chat".into(),
                since,
                update: SnapshotUpdate::Unchanged,
                observation: Some(observation.clone()),
            }],
        });
        let wire = owner.encode(&mut host, response).unwrap();
        let wire = serde_json::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
        let result = received(&mut controller, peer, wire);
        assert!(matches!(result.update, SnapshotUpdate::Unchanged));
        assert_eq!(
            serde_json::to_value(result.observation).unwrap(),
            serde_json::to_value(observation).unwrap()
        );
    }
}

#[test]
fn journal_watermark_reaches_remote_reader_when_message_body_is_unchanged() {
    use velune_application_api::conversation::ContentVersion;
    use velune_application_api::{ConversationOrganizationChange, ConversationReference};

    let mut initial = snapshot(cursor(1, 1), 2);
    let first = ContentVersion {
        message_id: initial.message_ids[0].clone(),
        segment: 0,
        sequence: 4,
        legacy_unix_ms: Some(123),
    };
    initial.conversation.content_version = Some(first);
    let (mut host, mut controller) = (Cache::default(), Cache::default());
    seed(&mut host, &mut controller, &initial);
    let (peer, owner, _) = request(&host, &controller, initial.cursor);
    let mut updated = initial.clone();
    updated.base = Some(initial.cursor);
    updated.cursor.sequence += 1;
    updated.messages.clear();
    let latest = ContentVersion {
        message_id: initial.message_ids[1].clone(),
        segment: 0,
        sequence: 5,
        legacy_unix_ms: None,
    };
    updated.conversation.content_version = Some(latest.clone());
    let wire = delivery(&mut host, owner, updated);
    let SnapshotUpdate::Changed { snapshot } = received(&mut controller, peer, wire).update else {
        panic!("missing watermark-only change")
    };
    assert!(snapshot.messages.is_empty());
    assert_eq!(snapshot.conversation.content_version, Some(latest.clone()));

    let command = Command::OrganizeConversations {
        conversations: vec![ConversationReference {
            runtime_id: snapshot.conversation.runtime_id,
            conversation_id: snapshot.conversation.id,
            native_read_state: None,
            displayed_activity_unix_ms: None,
            displayed_content_version: snapshot.conversation.content_version,
        }],
        change: ConversationOrganizationChange::NoteDisplayed { viewing_ms: 0 },
    };
    let received: Command = serde_json::from_slice(&serde_json::to_vec(&command).unwrap()).unwrap();
    let Command::OrganizeConversations { conversations, .. } = received else {
        panic!("missing displayed receipt")
    };
    assert_eq!(conversations[0].displayed_content_version, Some(latest));
    assert_eq!(conversations[0].displayed_activity_unix_ms, None);
}

#[test]
fn streamed_changes_round_trip_all_fields_and_stay_small_as_history_and_output_grow() {
    for entries in [2, 96] {
        let mut first = snapshot(cursor(1, 1), entries);
        first.follow_up.editable = first
            .message_ids
            .iter()
            .map(|id| EditableMessage {
                message_id: id.clone(),
                in_place: false,
                delete_only: false,
                delete_following: false,
                revision: None,
                following_turns: None,
            })
            .collect();
        let (mut host, mut controller) = (Cache::default(), Cache::default());
        seed(&mut host, &mut controller, &first);
        let mut rendered = first.clone();
        let mut current = first;
        for index in 1..=12 {
            let base = current.cursor;
            let (peer, owner, sent) = request(&host, &controller, base);
            assert_eq!(sent, base);
            current.cursor.sequence += 2; // The host can coalesce projection revisions.
            let mut changed = current.clone();
            changed.base = Some(base);
            changed.messages.clear();
            if index % 3 != 0 {
                let message = current.messages.last_mut().unwrap();
                let DeliveredBlock::Text { text } = &mut message.blocks[0] else {
                    unreachable!()
                };
                text.push_str("新增片段🌓\n");
                message.stamp += 1;
                changed.messages.push(message.clone());
            } else {
                current.stop_target = Some(format!("turn-{index}"));
                changed.stop_target = current.stop_target.clone();
                // Acquiring input control changes these permissions together,
                // including for older messages whose bodies are unchanged.
                for choice in &mut current.follow_up.editable {
                    choice.in_place = !choice.in_place;
                    choice.delete_only = choice.in_place;
                    choice.delete_following = choice.in_place;
                }
                changed.follow_up.editable = current.follow_up.editable.clone();
            }
            let expected = serde_json::to_value(&changed).unwrap();
            let wire = delivery(&mut host, owner, changed);
            assert!(serde_json::to_vec(&wire).unwrap().len() < 950);
            let result = received(&mut controller, peer, wire);
            assert_eq!(result.since, base);
            let SnapshotUpdate::Changed { mut snapshot } = result.update else {
                panic!("missing change")
            };
            assert_eq!(serde_json::to_value(&snapshot).unwrap(), expected);

            let mut bodies: HashMap<_, _> = rendered
                .messages
                .into_iter()
                .map(|message| (message.id.clone(), message))
                .collect();
            bodies.extend(
                snapshot
                    .messages
                    .drain(..)
                    .map(|message| (message.id.clone(), message)),
            );
            snapshot.messages = snapshot
                .message_ids
                .iter()
                .map(|id| bodies.remove(id).unwrap())
                .collect();
            snapshot.base = None;
            assert_eq!(
                serde_json::to_value(&snapshot).unwrap(),
                serde_json::to_value(&current).unwrap(),
            );
            rendered = snapshot;
        }
    }
}

#[test]
fn a_lost_delivery_can_use_the_previous_base_until_a_window_switch() {
    let (mut host, mut controller) = (Cache::default(), Cache::default());
    let first = snapshot(cursor(1, 1), 4);
    seed(&mut host, &mut controller, &first);
    let (_, owner, _) = request(&host, &controller, first.cursor);
    let mut skipped = first.clone();
    skipped.cursor.sequence += 1;
    skipped.base = Some(first.cursor);
    skipped.messages.clear();
    let _lost = delivery(&mut host, owner, skipped);

    let (peer, owner, sent) = request(&host, &controller, first.cursor);
    assert_eq!(sent, first.cursor);
    let full = snapshot(cursor(2, 1), 2); // The retained window was replaced.
    let expected = serde_json::to_value(&full).unwrap();
    let result = received(&mut controller, peer, delivery(&mut host, owner, full));
    assert_eq!(result.since, first.cursor);
    let SnapshotUpdate::Changed { snapshot } = result.update else {
        panic!("missing reset")
    };
    assert_eq!(serde_json::to_value(&snapshot).unwrap(), expected);
    let (_, _, sent) = request(&host, &controller, snapshot.cursor);
    assert_eq!(sent, snapshot.cursor);
    let (_, _, sent) = request(&host, &controller, first.cursor);
    assert_eq!(sent, FULL_SNAPSHOT);
}

#[test]
fn overlapping_watch_and_poll_keep_their_common_base_for_one_more_update() {
    let (mut host, mut phone) = (Cache::default(), Cache::default());
    let first = snapshot(cursor(1, 1), 16);
    seed(&mut host, &mut phone, &first);
    // The phone sent both operations before it saw the result of the poll.
    // The second operation reaches the host after the poll advanced its cache.
    let (poll, update, _) = request(&host, &phone, first.cursor);
    let mut second = first.clone();
    second.cursor.sequence = 2;
    second.base = Some(first.cursor);
    second.messages.clear();
    let poll_reply = delivery(&mut host, update, second.clone());
    let (watch, follow, sent) = request(&host, &phone, first.cursor);
    assert_eq!(
        sent, first.cursor,
        "overlapping request reloaded the whole history"
    );
    received(&mut phone, poll, poll_reply);
    let mut third = second.clone();
    third.cursor.sequence = 3;
    third.can_read_working_changes = false;
    let reply = delivery(&mut host, follow, third.clone());
    assert!(serde_json::to_vec(&reply).unwrap().len() < 1024);
    let SnapshotUpdate::Changed { snapshot } = received(&mut phone, watch, reply).update else {
        panic!("missing watch result");
    };
    assert_eq!(
        serde_json::to_value(&snapshot).unwrap(),
        serde_json::to_value(&third).unwrap()
    );
    for at in [second.cursor, third.cursor] {
        assert_eq!(request(&host, &phone, at).2, at);
    }
    assert_eq!(request(&host, &phone, first.cursor).2, FULL_SNAPSHOT);
}

#[test]
fn late_responses_cannot_restore_removed_messages_or_apply_to_the_wrong_base() {
    let (mut host, mut controller) = (Cache::default(), Cache::default());
    let initial = snapshot(cursor(1, 1), 4);
    seed(&mut host, &mut controller, &initial);
    let (late_peer, late_owner, _) = request(&host, &controller, initial.cursor);
    let (early_peer, early_owner, _) = request(&host, &controller, initial.cursor);
    let mut update = initial.clone();
    update.base = Some(initial.cursor);
    update.messages.clear();
    update.cursor.sequence = 5;
    update.message_ids.remove(1);
    update.transcript_items.remove(1);
    let mut edited = initial.messages[2].clone();
    edited.blocks = vec![DeliveredBlock::ContextCompaction {
        text: "整理后的上下文".into(),
    }];
    edited.stamp += 1;
    update.messages.push(edited);
    let expected = serde_json::to_value(&update).unwrap();
    let wire = delivery(&mut host, early_owner, update.clone());
    let Response::AwaitRemoteChanges(notice) = &wire else {
        panic!("missing wire notice")
    };
    let WireUpdate::Delta(delta) = &notice.conversations[0].update else {
        panic!("missing delta")
    };
    let mut wrong = *delta.clone();
    wrong.base.sequence += 2;
    assert!(
        early_peer.watches[0]
            .base
            .as_ref()
            .unwrap()
            .apply(wrong)
            .is_none()
    );
    let SnapshotUpdate::Changed { snapshot } = received(&mut controller, early_peer, wire).update
    else {
        panic!("missing rewritten transcript");
    };
    assert_eq!(serde_json::to_value(snapshot).unwrap(), expected);
    let newest = update.cursor;

    update.cursor.sequence = 3;
    update.message_ids = initial.message_ids;
    update.transcript_items = initial.transcript_items;
    update.messages.clear();
    received(
        &mut controller,
        late_peer,
        delivery(&mut host, late_owner, update),
    );
    let (_, _, sent) = request(&host, &controller, newest);
    assert_eq!(sent, newest);
    controller = Cache::default();
    let (_, _, sent) = request(&host, &controller, newest);
    assert_eq!(sent, FULL_SNAPSHOT);
}

#[test]
fn a_saved_cursor_cannot_skip_history_for_another_identity_view_or_host_instance() {
    let mut cache = Cache::default();
    let client = |local: &str, peer: &str, instance: &str, view: &str| View::Controller {
        local: local.into(),
        peer: peer.into(),
        incarnation: instance.into(),
        view: ClientViewId(view.into()),
    };
    let original = client("phone", "home", "first", "active");
    let other = client("phone", "work", "first", "active");
    let can_reuse = |cache: &Cache, view: &View| {
        Receipt::prepare(&stop_command(), || view.clone())
            .unwrap()
            .prior(cache)
            .and_then(|state| state.retained())
            .is_some()
    };
    let at = cursor(1, 1);
    let sent = |cache: &Cache, view: &View| {
        let mut command = Command::ReadSnapshotUpdate {
            runtime_id: "runtime".into(),
            conversation_id: "runtime:chat".into(),
            since: at,
        };
        Exchange::prepare(cache, view, &mut command, false);
        let Command::ReadSnapshotUpdate { since, .. } = command else {
            unreachable!()
        };
        since
    };
    let open = |cache: &mut Cache, view: &View| {
        let mut command = Command::ReadConversation {
            runtime_id: "runtime".into(),
            conversation_id: "runtime:chat".into(),
        };
        Exchange::prepare(cache, view, &mut command, false)
            .decode(
                cache,
                Response::ReadConversation(SnapshotResult {
                    snapshot: Some(snapshot(at, 6)),
                    composer_target_basis: None,
                    submitted_message_id: None,
                    submission_receipt: None,
                    continuation: None,
                }),
            )
            .unwrap();
    };
    open(&mut cache, &original);
    assert_eq!(sent(&cache, &original), at);
    assert!(can_reuse(&cache, &original));
    for changed in [
        client("tablet", "home", "first", "active"),
        client("phone", "home", "second", "active"),
        client("phone", "home", "first", "archive"),
        other.clone(),
    ] {
        assert_eq!(sent(&cache, &changed), FULL_SNAPSHOT);
        assert!(!can_reuse(&cache, &changed));
    }
    open(&mut cache, &other);
    cache.forget("home");
    assert_eq!(sent(&cache, &original), FULL_SNAPSHOT);
    assert!(!can_reuse(&cache, &original));
    assert!(can_reuse(&cache, &other));
    assert_eq!(sent(&cache, &other), at);
}

#[test]
fn direct_snapshot_read_keeps_the_native_delta_base() {
    let (mut host, mut controller) = (Cache::default(), Cache::default());
    let initial = snapshot(cursor(1, 1), 2);
    seed(&mut host, &mut controller, &initial);
    let mut command = Command::ReadSnapshotUpdate {
        runtime_id: "runtime".into(),
        conversation_id: "runtime:chat".into(),
        since: initial.cursor,
    };
    let peer = Exchange::prepare(&controller, &view(), &mut command, false);
    let owner = Exchange::prepare(&host, &view(), &mut command, false);
    let mut changed = initial.clone();
    changed.base = Some(initial.cursor);
    changed.cursor.sequence += 1;
    changed.messages.clear();
    changed.can_read_working_changes = false;
    changed.older_cursor = Some("earlier-page".into());
    let expected = serde_json::to_value(&changed).unwrap();
    let sent = owner
        .encode(
            &mut host,
            Response::ReadSnapshotUpdate(SnapshotUpdate::Changed { snapshot: changed }),
        )
        .unwrap();
    assert!(matches!(
        sent,
        Response::ReadRemoteSnapshotUpdate(WireUpdate::Delta(_))
    ));
    let Some(Response::ReadSnapshotUpdate(SnapshotUpdate::Changed { snapshot })) =
        peer.decode(&mut controller, sent)
    else {
        panic!("direct poll did not return the existing snapshot type");
    };
    assert_eq!(serde_json::to_value(snapshot).unwrap(), expected);
}

fn stop_command() -> Command {
    Command::CancelObservedTurn {
        runtime_id: "runtime".into(),
        conversation_id: "runtime:chat".into(),
        turn_id: "observed:turn".into(),
    }
}

#[test]
fn a_control_receipt_can_be_followed_by_a_small_delta_without_replaying_history() {
    for response in [Response::Cancel, Response::ReplyRuntimeInteraction] {
        let host = VeluneTranscriptCache::new();
        let phone = VeluneTranscriptCache::new();
        let first = snapshot(cursor(1, 1), 8);
        seed(
            &mut host.lock().unwrap(),
            &mut phone.lock().unwrap(),
            &first,
        );
        let receipt = snapshot(cursor(1, 2), 9);
        let reply = response(SnapshotResult {
            snapshot: Some(receipt.clone()),
            composer_target_basis: None,
            submitted_message_id: None,
            submission_receipt: None,
            continuation: None,
        });
        for cache in [&host, &phone] {
            Receipt::prepare(&stop_command(), view)
                .unwrap()
                .record(cache, &reply);
        }
        let (client, server, since) = request(
            &host.lock().unwrap(),
            &phone.lock().unwrap(),
            receipt.cursor,
        );
        assert_eq!(since, receipt.cursor);
        let mut next = receipt.clone();
        next.cursor.sequence += 1;
        next.base = Some(receipt.cursor);
        next.messages.clear();
        next.can_read_working_changes = false;
        let sent = delivery(&mut host.lock().unwrap(), server, next.clone());
        assert!(serde_json::to_vec(&sent).unwrap().len() < 1024);
        let SnapshotUpdate::Changed { snapshot } =
            received(&mut phone.lock().unwrap(), client, sent).update
        else {
            panic!("missing change after control");
        };
        assert_eq!(
            serde_json::to_value(snapshot).unwrap(),
            serde_json::to_value(next).unwrap()
        );
    }
}

#[test]
fn transcript_delta_keeps_both_answer_segments_and_their_work_identities() {
    let mut initial = snapshot(cursor(1, 1), 4);
    initial.transcript_turns.push(serde_json::from_value(serde_json::json!({
        "id":"turn", "userMessageId":"message-0", "isRunning":true,
        "segments":[{"id":"turn", "workMessageIds":[], "workSteps":[], "workStatus":[], "live":null,
            "reply":{"id":"message-1","messageId":"message-1","start":0,"end":1},
            "isRunning":false,"showsTurnDetails":false},
            {"id":"turn/after:message-1", "workMessageIds":["message-2"], "workSteps":[], "workStatus":[], "live":null,
            "reply":null,"isRunning":true,"showsTurnDetails":true}]
    })).unwrap());
    initial.transcript_items = vec![
        TranscriptItem::Message {
            id: "message-0".into(),
            message_id: "message-0".into(),
        },
        TranscriptItem::Message {
            id: "message-1".into(),
            message_id: "message-1".into(),
        },
        TranscriptItem::Work {
            turn_id: "turn".into(),
            segment_id: "turn/after:message-1".into(),
        },
    ];
    let (mut host, mut controller) = (Cache::default(), Cache::default());
    seed(&mut host, &mut controller, &initial);
    let (peer, owner, _) = request(&host, &controller, initial.cursor);
    let mut update = initial.clone();
    update.base = Some(initial.cursor);
    update.cursor.sequence += 1;
    update.messages.clear();
    let segment = &mut update.transcript_turns[0].segments[1];
    segment.reply = Some(TranscriptBlockRange {
        id: "message-3".into(),
        message_id: "message-3".into(),
        start: 0,
        end: 1,
    });
    segment.is_running = false;
    update.transcript_items.push(TranscriptItem::Message {
        id: "message-3".into(),
        message_id: "message-3".into(),
    });
    let wire = delivery(&mut host, owner, update.clone());
    let SnapshotUpdate::Changed { snapshot } = received(&mut controller, peer, wire).update else {
        panic!("missing second reply segment");
    };
    assert_eq!(snapshot.transcript_turns, update.transcript_turns);
    assert_eq!(snapshot.transcript_items, update.transcript_items);
}
