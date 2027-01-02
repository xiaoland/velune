use super::*;
use crate::config::ConversationInitiatorFilter;
use velune_conversation::{ConversationInitiator, ConversationTitle};

#[test]
fn conversations_without_origin_evidence_only_appear_under_all() {
    let fixture = Fixture::new(false);
    let mut app = crate::Application::open(Options {
        home_directory: fixture.0.to_path_buf(),
        resources_directory: fixture.0.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let make = |id: &str, initiator| ListedSource {
        summary: ConversationSummary {
            id: format!("synthetic:{id}"),
            title: ConversationTitle::Native(id.into()),
            updated_at_unix_ms: Some(5),
            created_at_unix_ms: Some(5),
            runtime_id: "synthetic".into(),
            cwd: None,
            can_rename: true,
            can_delete: true,
            parent_conversation_id: None,
            native_read_state: None,
            fork_parent_id: None,
            initiator,
            native_activity: None,
            content_version: None,
        }
        .into(),
        archived_natively: false,
        provisional: false,
    };
    let sources = vec![
        make("mine", Some(ConversationInitiator::Human)),
        make("unknown", None),
        make("agent", Some(ConversationInitiator::Agent)),
    ];
    macro_rules! ids {
        ($core:expr, $filter:expr) => {{
            $core.conversation_browser_preferences.initiator = $filter;
            let mut ids = $core
                .browse_window(sources.clone(), None, true, false)
                .conversations
                .iter()
                .map(|row| row.conversation.id.clone())
                .collect::<Vec<_>>();
            ids.sort();
            ids
        }};
    }
    assert_eq!(ids!(core, None), ["synthetic:mine"]);
    assert_eq!(
        ids!(core, Some(ConversationInitiatorFilter::Agent)),
        ["synthetic:agent"]
    );
    assert_eq!(
        ids!(core, Some(ConversationInitiatorFilter::All)),
        ["synthetic:agent", "synthetic:mine", "synthetic:unknown"]
    );
    // A host-confirmed creation action outranks what the native record suggests.
    core.record_conversation_initiator("synthetic:unknown", ConversationInitiator::Human)
        .unwrap();
    assert_eq!(ids!(core, None), ["synthetic:mine", "synthetic:unknown"]);
}
