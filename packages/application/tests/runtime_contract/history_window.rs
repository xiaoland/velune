use super::*;
use velune_application_api::ConversationHistoryPage;

const REPEATED: &str = "same request in two native turns";

pub(super) struct Window {
    pub native: &'static str,
    pub configure: fn(&mut Value),
    pub cold_reply: fn(&mut Peer) -> Value,
    pub echo: fn(&Value) -> String,
    pub fixture_turn: fn(usize, &str) -> Value,
    pub late_echo: fn(&mut Peer, &str),
}

fn history(id: &str, before: Option<String>, retain: bool) -> Command {
    Command::ReadConversationHistoryPage {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.into(),
        before,
        retain,
    }
}

#[track_caller]
fn page(result: Result<Response, Failure>) -> ConversationHistoryPage {
    let result = result.unwrap();
    let Response::ReadConversationHistoryPage(Some(page)) = result else {
        panic!("expected readable native history");
    };
    page
}

fn assert_saved_settings(snapshot: &DeliveredSnapshot, id: &str, runtime: &Runtime) {
    let turn = snapshot
        .transcript_turns
        .iter()
        .find(|turn| turn.user_message_id == id)
        .expect("the accepted native user message must remain visible");
    let settings = turn
        .settings
        .as_ref()
        .expect("C15 accepted settings must follow the native user ID");
    assert_eq!(settings.effort.as_deref(), runtime.settings.effort);
    assert_eq!(
        settings.permission_mode.as_deref(),
        runtime.settings.permission
    );
    assert_eq!(settings.model_selection, Some((runtime.next)()));
}

fn accepted_settings(runtime: &Runtime) {
    let window = runtime.history.window.as_ref().unwrap();
    let mut peer = Peer::registered_with(runtime, window.configure);
    let source = format!("{RUNTIME_ID}:{}", window.native);
    let other = format!("{RUNTIME_ID}:{}", runtime::OTHER_THREAD);
    peer.id = source.clone();
    // One intervening turn keeps the older duplicate outside the cold window.
    let old_turns = [
        (window.fixture_turn)(0, REPEATED),
        (window.fixture_turn)(1, "newest history"),
    ];
    peer.root.write("history", json!(old_turns).to_string());
    peer.root.touch("hold-window");

    let pending = peer.begin(history(&source, None, true));
    let release = (window.cold_reply)(&mut peer);
    input::pending(&pending);
    let unrelated = page(response(
        peer.begin_as("other", history(&other, None, false)),
    ));
    assert_eq!(unrelated.snapshot.conversation.id, other);
    input::pending(&pending);
    peer.native(release);
    let cold = page(response(pending));
    peer.disconnect();
    assert!(
        cold.older_cursor.is_some(),
        "the old duplicate must be outside the latest window"
    );
    assert!(
        !cold
            .snapshot
            .message_ids
            .contains(&"old-user-0".to_string())
    );

    let submission = peer.begin(Command::SendTurn {
        submission_id: Some("window-settings".into()),
        source_runtime_id: RUNTIME_ID.into(),
        conversation_id: source.clone(),
        target_runtime_id: RUNTIME_ID.into(),
        selection: Some((runtime.next)()),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            effort: runtime.settings.effort.map(str::to_owned),
            permission_mode: runtime.settings.permission.map(str::to_owned),
            ..input(REPEATED)
        },
    });
    let request = peer.prompt(REPEATED);
    (runtime.settings.check)(&request);
    peer.signal(Signal::Accepted, &request);
    response(submission).unwrap();
    (window.late_echo)(&mut peer, REPEATED);
    peer.signal(Signal::Echo, &request);
    peer.signal(Signal::Completed, &request);
    let accepted = (window.echo)(&request);
    let live = peer.snapshot_when("accepted native user ID and terminal", |s| {
        s.run_state == RunState::Idle && s.message_ids.contains(&accepted)
    });
    assert_saved_settings(&live, &accepted, runtime);

    let mut cursor = live.older_cursor.or(cold.older_cursor);
    loop {
        let before = cursor
            .take()
            .expect("pagination must reach the old same-text turn");
        let older = page(peer.execute(history(&source, Some(before.clone()), true)));
        if let Some(old) = older
            .snapshot
            .transcript_turns
            .iter()
            .find(|t| t.user_message_id == "old-user-0")
        {
            assert_ne!(
                old.settings
                    .as_ref()
                    .and_then(|s| s.model_selection.as_ref()),
                Some(&(runtime.next)()),
                "C15 an older same-text input must not inherit this turn's request"
            );
            break;
        }
        cursor = older.older_cursor;
        assert_ne!(cursor.as_deref(), Some(before.as_str()));
    }
    let other_page = page(peer.execute(history(&other, None, true)));
    assert_eq!(other_page.snapshot.conversation.id, other);
    assert!(
        other_page.snapshot.transcript_turns.iter().all(|turn| {
            turn.settings
                .as_ref()
                .and_then(|s| s.model_selection.as_ref())
                != Some(&(runtime.next)())
        }),
        "C15 a different native source must not inherit the submitted settings"
    );
    let returned = peer.snapshot().unwrap();
    assert_saved_settings(&returned, &accepted, runtime);
    peer.app.close(false).unwrap();
    peer.app = Peer::open(&peer.root);
    let reopened = page(peer.execute(history(&source, None, true)));
    assert_saved_settings(&reopened.snapshot, &accepted, runtime);
    peer.app.close(false).unwrap();
}

#[test]
fn codex_c15_accepted_settings_keep_native_identity() {
    accepted_settings(&CODEX);
}
