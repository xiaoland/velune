use super::*;

fn history_session(id: &str, weight: usize) -> Session {
    let mut snapshot: crate::conversation::ConversationSnapshot =
        serde_json::from_value(serde_json::json!({
            "revision": 1,
            "conversation": {"id": id, "title": {"source": "untitled"}, "runtimeId": "synthetic"},
            "contextRuntimeId": "synthetic", "resourceId": null, "modelRecordKey": null,
            "runState": "idle", "messages": [], "transcriptTurns": [], "transcriptItems": [],
            "transcriptOutline": [], "transcriptMessageIdentities": [],
            "actions": {"canSend": true, "canCancel": false, "canSwitch": true}
        }))
        .unwrap();
    snapshot.messages.push(crate::conversation::Message {
        completed: true,
        id: "synthetic-message".into(),
        role: crate::conversation::MessageRole::Assistant,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        blocks: vec![crate::conversation::MessageBlock::Text {
            text: "x".repeat(weight),
        }],
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    });
    Session {
        active_state: ActiveState::History(Box::new(snapshot.into())),
        ..Session::default()
    }
}

#[test]
fn byte_budget_evicts_oldest_reopenable_history_and_preserves_pinned_views() {
    let mut parked = vec![
        history_session("protected", 20 * 1024 * 1024),
        history_session("oldest", 30 * 1024 * 1024),
        history_session("newest", 20 * 1024 * 1024),
    ];
    let mut kept = vec![true, false, false];

    trim_history_sessions(&mut parked, &mut kept, &std::collections::BTreeSet::new());

    let ids: Vec<_> = parked
        .iter()
        .filter_map(|session| {
            session
                .projected()
                .map(|view| view.conversation.id.as_str())
        })
        .collect();
    assert_eq!(ids, ["protected", "newest"]);
    let retained_bytes: usize = parked
        .iter()
        .filter_map(|session| session.history_cache_weight.map(|(_, _, bytes)| bytes))
        .sum();
    assert!(retained_bytes <= RETAINED_HISTORY_BYTES);
    let content_length = |index: usize| {
        let snapshot = parked[index].projected().unwrap();
        let crate::conversation::MessageBlock::Text { text } = &snapshot.messages[0].blocks[0]
        else {
            panic!("synthetic history message should remain complete")
        };
        text.len()
    };
    assert_eq!(content_length(0), 20 * 1024 * 1024);
    assert_eq!(content_length(1), 20 * 1024 * 1024);
}

#[test]
fn visible_history_exceeds_soft_byte_budget_until_its_observation_is_removed() {
    let mut first = history_session("visible-first", 1);
    let mut second = history_session("visible-second", 1);
    let mut hidden = history_session("hidden", 1);
    first.history_cache_weight = Some((1, 1, 40 * 1024 * 1024));
    second.history_cache_weight = Some((1, 1, 40 * 1024 * 1024));
    hidden.history_cache_weight = Some((1, 1, 1024 * 1024));
    let mut parked = vec![first, second, hidden];
    let mut kept = vec![false; parked.len()];
    let visible = std::collections::BTreeSet::from([
        ("synthetic".into(), "visible-first".into()),
        ("synthetic".into(), "visible-second".into()),
    ]);

    trim_history_sessions(&mut parked, &mut kept, &visible);
    assert_eq!(parked.len(), 2);
    let retained = parked
        .iter()
        .filter_map(|session| session.history_cache_weight.map(|(_, _, bytes)| bytes))
        .sum::<usize>();
    assert_eq!(retained, 80 * 1024 * 1024);
    assert!(
        parked
            .iter()
            .all(|session| session.projected().is_some_and(|snapshot| {
                visible.contains(&(
                    snapshot.context_runtime_id.clone(),
                    session.conversation_id().unwrap().to_owned(),
                ))
            }))
    );

    let remaining =
        std::collections::BTreeSet::from([("synthetic".into(), "visible-second".into())]);
    kept = vec![false; parked.len()];
    trim_history_sessions(&mut parked, &mut kept, &remaining);
    assert_eq!(parked.len(), 1);
    assert_eq!(parked[0].conversation_id(), Some("visible-second"));
}

#[test]
fn parked_weight_is_invalidated_after_same_revision_message_growth() {
    let mut session = history_session("synthetic", 32);
    let before = session.history_cache_weight();
    let ActiveState::History(snapshot) = &session.active_state else {
        unreachable!()
    };
    let mut replacement = snapshot.try_clone().unwrap();
    let crate::conversation::MessageBlock::Text { text } = &mut replacement.messages[0].blocks[0]
    else {
        unreachable!()
    };
    text.push_str(&"y".repeat(1024));
    assert_eq!(replacement.revision, 1, "the source may reuse its revision");
    assert_eq!(
        replacement.messages.len(),
        1,
        "the message count is unchanged"
    );

    session.set_history(replacement);
    assert!(session.history_cache_weight.is_none());
    assert!(session.history_cache_weight() > before);
}

#[cfg(unix)]
#[test]
fn history_eviction_does_not_reset_shared_control_observation() {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    let agent_dir =
        std::env::temp_dir().join(format!("velune-memory-control-{}", std::process::id()));
    let locks = agent_dir.join("thread-writer-locks");
    fs::create_dir_all(&locks).unwrap();
    let native_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
    let target = velune_agent_runtime::control::Target {
        execution: velune_agent_runtime::execution::ExecutionTarget::Local,
        os_home: None,
        agent_dir: agent_dir.clone(),
        native_id: native_id.into(),
        probe: velune_agent_runtime::control::Probe::Codex,
    };
    let oversized = history_session("oversized", RETAINED_HISTORY_BYTES + 1);
    let observations = control::ControlObservations::new().unwrap();
    assert_eq!(
        observations.access(target.clone()),
        crate::conversation::InputAccess::CheckingControl
    );
    let mut parked = vec![oversized];
    let mut kept = vec![false];
    trim_history_sessions(&mut parked, &mut kept, &std::collections::BTreeSet::new());
    assert!(
        parked.is_empty(),
        "the transcript exceeded the byte budget and was evicted"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        let status = observations.access(target.clone());
        if status != crate::conversation::InputAccess::CheckingControl || Instant::now() >= deadline
        {
            break status;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status, crate::conversation::InputAccess::Editable);
    fs::remove_dir_all(agent_dir).unwrap();
}
