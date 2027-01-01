use super::*;

fn store(format: SessionFormat) -> SessionStore {
    SessionStore {
        format,
        agent_dir: PathBuf::new(),
        sessions: PathBuf::new(),
    }
}

#[test]
fn file_events_match_transcript_identity_and_keep_directory_fallback() {
    let claude = store(SessionFormat::ClaudeCode);
    let touches = |path, id| claude.event_may_touch(Path::new(path), id).unwrap();
    assert!(touches("project/thread.jsonl", "thread"));
    assert!(!touches("project/other.jsonl", "thread"));
    assert!(touches("project/thread.jsonl", "thread/agent-child"));
    assert!(touches(
        "project/thread/subagents/agent-child.jsonl",
        "thread/agent-child"
    ));
    assert!(!touches(
        "project/other/subagents/agent-child.jsonl",
        "thread/agent-child"
    ));
    assert!(!touches(
        "project/thread/subagents/agent-other.jsonl",
        "thread/agent-child"
    ));
    assert!(!touches(
        "project/thread/subagents/agent-child.jsonl",
        "thread"
    ));
    assert!(touches("project/thread/subagents", "thread/agent-child"));
    assert!(touches("project", "thread"));

    let codex = store(SessionFormat::Codex);
    let id = "01234567-89ab-4cde-8fab-0123456789ab";
    let other = "11234567-89ab-4cde-8fab-0123456789ab";
    let touches = |path: String| codex.event_may_touch(Path::new(&path), id).unwrap();
    assert!(touches(format!(
        "2026/12/16/rollout-2026-12-16T10-00-00-{id}.jsonl"
    )));
    assert!(!touches(format!(
        "2026/12/16/rollout-2026-12-16T10-00-00-{other}.jsonl"
    )));
    assert!(touches("2026/12/16".into()));

    let pi = store(SessionFormat::Pi);
    assert_eq!(pi.event_may_touch(Path::new("w/s.jsonl"), id), None);
}
