use super::*;
use crate::ConversationGroupKey;
use velune_conversation::{ConversationSummary, ConversationTitle};

fn listed(runtime: &str, native: &str) -> ListedConversation {
    ListedConversation {
        conversation: ConversationSummary {
            id: format!("{runtime}:{native}"),
            title: ConversationTitle::Native("Fix the dock".into()),
            updated_at_unix_ms: Some(1_766_567_000_000),
            created_at_unix_ms: Some(1_766_500_000_000),
            runtime_id: runtime.into(),
            cwd: Some("/work/velune".into()),
            can_rename: true,
            can_delete: true,
            parent_conversation_id: None,
            native_read_state: None,
            fork_parent_id: None,
            initiator: None,
            native_activity: None,
            content_version: None,
        },
        native_id: native.into(),
        agents_uri: Some(format!("agents://{runtime}/{native}")),
        agent_uri_unavailable: None,
        positions: None,
        pinned: false,
        unread: false,
        status: crate::ConversationActivityStatus::Read,
        archived: false,
        project: Some("/work/velune".into()),
        worktree_label: Some("session-info".into()),
        worktree_branch: Some("feat/session-info".into()),
        moved: false,
        failed: false,
        group: None::<ConversationGroupKey>,
    }
}

fn source(listed: ListedConversation) -> SessionInfoSource {
    SessionInfoSource {
        listed,
        environment: Some("Mac".into()),
        usage: None,
        native_store: None,
        parent_title: None,
        utc_offset_minutes: 480,
    }
}

#[test]
fn projects_only_populated_sections_and_rows() {
    let mut s = source(listed("codex", ""));
    s.listed.conversation.cwd = None;
    s.listed.conversation.created_at_unix_ms = None;
    s.listed.project = None;
    s.listed.worktree_label = None;
    s.listed.worktree_branch = None;
    s.listed.agents_uri = None;
    s.environment = None;
    assert!(session_info(&s).sections.is_empty());

    s.listed.native_id = "native".into();
    s.native_store = Some(NativeStore {
        path: "/host/rollout.jsonl".into(),
        bytes: Some(3 * 1024 * 1024),
    });
    let info = session_info(&s);
    assert_eq!(info.sections.len(), 1);
    let rows = &info.sections[0].rows;
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["identity.nativeId", "identity.path"]
    );
    assert_eq!(rows[1].copy_text.as_deref(), Some("/host/rollout.jsonl"));
    let SessionInfoValue::Text { text } = &rows[1].value else {
        panic!("record path is missing")
    };
    assert!(text.starts_with("/host/rollout.jsonl (3"), "{text}");
}

#[test]
fn uses_the_core_total_and_copies_the_exact_new_token_count() {
    let mut s = source(listed("codex", "abc"));
    let mut usage = ConversationUsage {
        input_tokens: Some(2_224_883),
        output_tokens: Some(3_955),
        cache_read_tokens: Some(2_172_208),
        cache_read_complete: true,
        tokens_complete: true,
        ..Default::default()
    };
    usage.refresh_token_total();
    s.usage = Some(usage);
    let info = session_info(&s);
    assert_eq!(
        info.sections
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["location", "usage", "identity"]
    );
    let rows = &info.sections[1].rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].id, "usage.tokens");
    assert_eq!(rows[1].copy_text.as_deref(), Some("56630"));
    let SessionInfoValue::Localized { text } = &rows[1].value else {
        panic!("token label is missing")
    };
    assert_eq!(text.args, ["56.6k", "2.2M"]);
}
