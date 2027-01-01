use super::*;
use std::time::{Duration, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SESSION: &str = "64bf9165-4d47-4c22-bde6-a20b694a19de";
const BASE_MS: u64 = 1_800_000_000_000;

fn set_modified(path: &Path, ms: u64) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .unwrap();
}

struct Agent {
    id: &'static str,
    meta: &'static str,
    /// Offsets from BASE_MS.
    meta_at: u64,
    transcript_at: u64,
}

fn agent(id: &'static str, meta: &'static str, meta_at: u64, transcript_at: u64) -> Agent {
    Agent {
        id,
        meta,
        meta_at,
        transcript_at,
    }
}

fn notification(agent: &str, status: &str, at_ms: u64) -> String {
    let seconds = at_ms / 1000;
    let text = format!(
        "<task-notification><task-id>{agent}</task-id><status>{status}</status></task-notification>"
    );
    // Same shape as a real record; the body is irrelevant to the reader.
    // BASE_MS is 2027-01-15T08:00:00Z; offsets here stay within the hour.
    format!(
        r#"{{"type":"user","origin":{{"kind":"task-notification"}},"timestamp":"2027-01-15T08:{:02}:{:02}.000Z","message":{{"role":"user","content":"{text}"}}}}"#,
        (seconds - BASE_MS / 1000) / 60,
        (seconds - BASE_MS / 1000) % 60
    )
}

/// A Claude config directory with this test process as the live one, shaped
/// like the real on-disk layout. `notices` are (agent, status, offset).
fn fixture(
    name: &str,
    status: &str,
    agents: &[Agent],
    notices: &[(&str, &str, u64)],
) -> (Fixture, SessionStore) {
    let root = std::env::temp_dir().join(format!(
        "velune-claude-children-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let project = root.join("projects/-synthetic");
    let agents_dir = project.join(SESSION).join("subagents");
    fs::create_dir_all(&agents_dir).unwrap();
    fs::create_dir_all(root.join("sessions")).unwrap();
    let lines: Vec<String> = std::iter::once("{\"type\":\"summary\"}".to_owned())
        .chain(
            notices
                .iter()
                .map(|(agent, status, at)| notification(agent, status, BASE_MS + at)),
        )
        .collect();
    fs::write(
        project.join(format!("{SESSION}.jsonl")),
        lines.join("\n") + "\n",
    )
    .unwrap();
    for agent in agents {
        let transcript = agents_dir.join(format!("agent-{}.jsonl", agent.id));
        let meta = agents_dir.join(format!("agent-{}.meta.json", agent.id));
        fs::write(&transcript, "{}\n").unwrap();
        fs::write(&meta, agent.meta).unwrap();
        set_modified(&transcript, BASE_MS + agent.transcript_at);
        set_modified(&meta, BASE_MS + agent.meta_at);
    }
    let pid = std::process::id();
    fs::write(
        root.join(format!("sessions/{pid}.json")),
        format!(r#"{{"pid":{pid},"sessionId":"{SESSION}","status":"{status}"}}"#),
    )
    .unwrap();
    let store = SessionStore {
        format: SessionFormat::ClaudeCode,
        agent_dir: root.clone(),
        sessions: root.join("projects"),
    };
    (Fixture(root), store)
}

fn child(id: &str) -> String {
    format!("{SESSION}/agent-{id}")
}

fn running(store: &SessionStore) -> Vec<String> {
    store.running(&mut Processes::default())
}

#[test]
fn async_subagent_without_end_evidence_runs_while_the_parent_is_idle() {
    let (_root, store) = fixture(
        "idle",
        "idle",
        &[
            agent("arunning", r#"{"description":"x"}"#, 0, 5_000),
            agent("afinished", r#"{"finished":true}"#, 9_000, 9_000),
        ],
        &[],
    );
    assert_eq!(running(&store), vec![child("arunning")]);
}

#[test]
fn busy_parent_and_its_unfinished_children_are_both_running() {
    let (_root, store) = fixture(
        "busy",
        "busy",
        &[agent(
            "achild",
            r#"{"agentType":"general-purpose"}"#,
            0,
            1_000,
        )],
        &[],
    );
    assert_eq!(running(&store), vec![SESSION.to_owned(), child("achild")]);
}

#[test]
fn terminal_notification_ends_an_agent_whose_meta_was_never_finished() {
    // Aborted by an API error: no `finished` in meta, but a failed notice.
    let (_root, store) = fixture(
        "aborted",
        "idle",
        &[
            agent("aaborted", r#"{"description":"x"}"#, 0, 5_000),
            agent("akilled", r#"{"description":"x"}"#, 0, 5_000),
        ],
        &[("aaborted", "failed", 6_000), ("akilled", "killed", 6_000)],
    );
    assert!(running(&store).is_empty());
}

#[test]
fn agent_resumed_after_its_end_runs_again_until_the_next_notification() {
    // SendMessage resumed it: transcript written long after meta and notice.
    let (_root, store) = fixture(
        "resumed",
        "idle",
        &[
            agent("ameta", r#"{"finished":true}"#, 5_000, 30_000),
            agent("anotice", r#"{"description":"x"}"#, 0, 30_000),
        ],
        &[("anotice", "completed", 6_000)],
    );
    assert_eq!(running(&store), vec![child("ameta"), child("anotice")]);
    // The resumed run ends with a second notification after its last write.
    let (_root, store) = fixture(
        "resumed-done",
        "idle",
        &[agent("anotice", r#"{"description":"x"}"#, 0, 30_000)],
        &[
            ("anotice", "completed", 6_000),
            ("anotice", "completed", 31_000),
        ],
    );
    assert!(running(&store).is_empty());
}

#[test]
fn stopped_agent_ends_without_notification_until_it_is_resumed() {
    // TaskStop leaves only the interruption marker, then bookkeeping records.
    let stopped = concat!(
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use"}]}}"#,
        "\n",
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user for tool use]"}]}}"#,
        "\n",
        r#"{"type":"data-flow-records"}"#,
        "\n"
    );
    let (root, store) = fixture("stopped", "idle", &[agent("astopped", "{}", 0, 5_000)], &[]);
    let transcript = root.0.join(format!(
        "projects/-synthetic/{SESSION}/subagents/agent-astopped.jsonl"
    ));
    fs::write(&transcript, stopped).unwrap();
    assert!(running(&store).is_empty());

    let resumed = r#"{"type":"user","message":{"role":"user","content":"continue"}}"#;
    fs::write(&transcript, format!("{stopped}{resumed}\n")).unwrap();
    assert_eq!(running(&store), vec![child("astopped")]);
}

#[test]
fn notification_for_another_agent_does_not_end_this_one() {
    let (_root, store) = fixture(
        "other",
        "idle",
        &[agent("amine", r#"{"description":"x"}"#, 0, 5_000)],
        &[("aother", "completed", 9_000)],
    );
    assert_eq!(running(&store), vec![child("amine")]);
}

#[test]
fn finished_children_of_a_live_parent_are_not_running() {
    let (_root, store) = fixture(
        "done",
        "idle",
        &[agent("adone", r#"{"finished":true}"#, 5_000, 5_000)],
        &[],
    );
    assert!(running(&store).is_empty());
}

#[test]
fn unfinished_children_without_a_live_process_are_not_running() {
    let (root, store) = fixture("dead", "idle", &[agent("astale", "{}", 0, 1_000)], &[]);
    fs::remove_dir_all(root.0.join("sessions")).unwrap();
    assert!(running(&store).is_empty());
}

#[test]
fn guest_probe_report_deserializes_into_the_same_rule() {
    let report = r#"[{"session":"s","busy":false,"children":[
        {"agent":"a","finished":false,"metaMs":1000,"transcriptMs":2000},
        {"agent":"b","finished":false,"metaMs":1000,"transcriptMs":2000},
        {"agent":"c","finished":false,"interrupted":true,"metaMs":1000,"transcriptMs":2000}],
        "notices":[{"agent":"b","status":"killed","atMs":5000}]}]"#;
    let facts: Vec<SessionFacts> = serde_json::from_str(report).unwrap();
    assert_eq!(claude_running_ids(&facts), vec!["s/agent-a".to_owned()]);
}
