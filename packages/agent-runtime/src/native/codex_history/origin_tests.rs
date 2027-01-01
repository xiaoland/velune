use super::*;
use crate::execution::ExecutionTarget;
use velune_conversation::ConversationInitiator::{Agent, Human};

fn from_rollout(header: &str) -> Option<ConversationInitiator> {
    let home = velune_test_support::TempRoot::new("codex-origin-header");
    let rollout = home.join("rollout.jsonl");
    fs::write(&rollout, format!("{header}\nsynthetic transcript body")).unwrap();
    summary(
        &json!({"id": "synthetic-id", "path": rollout}),
        "codex",
        &ExecutionTarget::Local,
    )
    .unwrap()
    .initiator
}

fn header(payload: &str) -> String {
    format!(r#"{{"type":"session_meta","payload":{{"id":"synthetic-id",{payload}}}}}"#)
}

#[test]
fn a_program_launched_codex_thread_is_not_started_by_the_user() {
    // Same metadata shape as the reported acpsub thread: vscode + agent_created_thread.
    let acpsub =
        header(r#""originator":"acpsub","source":"vscode","thread_source":"agent_created_thread""#);
    assert_eq!(from_rollout(&acpsub), Some(Agent));
    let aither = header(r#""originator":"aither-acp","source":"vscode","thread_source":"user""#);
    assert_eq!(from_rollout(&aither), Some(Agent));
    let exec = header(r#""originator":"codex_exec","source":"exec""#);
    assert_eq!(from_rollout(&exec), Some(Agent));
    let sub =
        header(r#""source":{"subagent":{"thread_spawn":{"parent_thread_id":"p","depth":1}}}"#);
    assert_eq!(from_rollout(&sub), Some(Agent));
}

#[test]
fn app_server_listing_fields_classify_without_reading_the_rollout() {
    let local = ExecutionTarget::Local;
    for thread in [
        json!({"id":"a","source":"exec"}),
        json!({"id":"a","source":{"subAgent":"review"}}),
        json!({"id":"a","source":"vscode","threadSource":"agent_created_thread"}),
        json!({"id":"a","originator":"acpsub","source":"vscode"}),
    ] {
        assert_eq!(
            summary(&thread, "codex", &local).unwrap().initiator,
            Some(Agent),
            "{thread}"
        );
    }
}

#[test]
fn only_positive_interactive_evidence_counts_as_the_user() {
    let desktop =
        header(r#""originator":"Codex Desktop","source":"vscode","thread_source":"user""#);
    assert_eq!(from_rollout(&desktop), Some(Human));
    let cli = header(r#""originator":"codex_cli_rs","source":"cli""#);
    assert_eq!(from_rollout(&cli), Some(Human));
    let velune = header(r#""originator":"velune","source":"appServer""#);
    assert_eq!(from_rollout(&velune), Some(Human));
}

#[test]
fn missing_or_unverifiable_evidence_is_unknown_not_human() {
    assert_eq!(
        from_rollout(&header(r#""source":"vscode","thread_source":"user""#)),
        None
    );
    assert_eq!(
        from_rollout(&header(
            r#""originator":"some-wrapper","source":"appServer""#
        )),
        None
    );
    assert_eq!(from_rollout(&header(r#""cli_version":"0""#)), None);
    // A header that belongs to another thread is not evidence for this one.
    let other = r#"{"type":"session_meta","payload":{"id":"other","originator":"acpsub"}}"#;
    assert_eq!(from_rollout(other), None);
    let local = ExecutionTarget::Local;
    assert_eq!(
        summary(&json!({"id":"a"}), "codex", &local)
            .unwrap()
            .initiator,
        None
    );
}
