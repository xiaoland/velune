use super::*;

fn source(id: &str, run: AgentRun) -> AgentRowSource {
    AgentRowSource {
        conversation_id: id.into(),
        relation: AgentRelation::SubAgent,
        name: "核对构建".into(),
        hint: None,
        run,
        failed: false,
        started_at_unix_ms: Some(1_000),
        ended_at_unix_ms: Some(66_000),
        record: AgentRecord::default(),
        live: None,
        waiting: None,
        link_output: None,
    }
}

fn live(step: Option<MessageBlock>, total_tokens: Option<u64>) -> SubAgentLive {
    SubAgentLive {
        parent_conversation_id: None,
        conversation_id: "rt:child".into(),
        title: None,
        started_at_unix_ms: None,
        step,
        total_tokens,
        waiting: None,
    }
}

fn approval(command: &str) -> InteractionKind {
    InteractionKind::Approval {
        mode: Default::default(),
        title: "允许 Bash？".into(),
        detail: serde_json::json!({ "command": command }).to_string(),
        options: Vec::new(),
    }
}

#[test]
fn running_sub_agent_shows_its_streamed_step_and_tokens_over_the_stale_record() {
    let mut running = source("rt:child", AgentRun::Running);
    running.record.step = Some("读取 old.rs".into());
    running.record.context_tokens = Some(10);
    let edit = MessageBlock::Tool {
        tool_id: None,
        title: "Edit".into(),
        state: velune_conversation::ToolState::Running,
        activity: Some(ToolActivity::named(
            "Edit",
            &serde_json::json!({"file_path": "/w/app/List.swift"}),
        )),
        interrupted: false,
        output: None,
        conversation_id: None,
    };
    running.live = Some(live(Some(edit), Some(182_300)));
    let row = row(running);
    assert_eq!(row.detail, "编辑 List.swift");
    assert_eq!(row.tokens_label, "182.3k");
    assert_eq!(row.duration_label, None);
}

#[test]
fn an_agent_waiting_for_approval_leads_the_list_and_says_what_for() {
    let mut blocked = source("blocked", AgentRun::Running);
    blocked.started_at_unix_ms = Some(9_000);
    let mut facts = live(None, None);
    facts.waiting = Some(approval("adb screenrecord"));
    blocked.live = Some(facts);
    let mut done = source("done", AgentRun::Idle);
    done.ended_at_unix_ms = Some(99_000);
    let rows = agent_rows("p", vec![done, source("busy", AgentRun::Running), blocked]);
    let ids: Vec<_> = rows
        .rows
        .iter()
        .map(|r| r.conversation_id.as_str())
        .collect();
    assert_eq!(ids, ["blocked", "busy", "done"]);
    assert_eq!(rows.rows[0].status, AgentStatus::Waiting);
    assert_eq!(rows.rows[0].detail, "等你批准：运行 adb screenrecord");
    assert_eq!(rows.summary, "1 个等你，1 个运行");
}

#[test]
fn unreported_tokens_and_activity_are_a_dash_and_never_a_number() {
    let mut running = source("rt:child", AgentRun::Running);
    running.live = Some(live(None, None));
    let row = row(running);
    assert_eq!((row.detail.as_str(), row.tokens_label.as_str()), ("—", "—"));
}

#[test]
fn finished_rows_show_the_failure_reason_or_the_first_result_sentence() {
    let mut failed = source("f", AgentRun::Idle);
    failed.failed = true;
    failed.record.failure = Some("额度用尽\nClaude Code 错误类型：rate_limit".into());
    assert_eq!(row(failed).detail, "失败：额度用尽");
    let mut done = source("d", AgentRun::Idle);
    done.record.outcome = Some(TurnOutcome::Completed);
    done.record.last_reply = Some("## 结论\n\n细节".into());
    let done = row(done);
    assert_eq!(done.detail, "结论");
    assert_eq!(done.duration_label.as_deref(), Some("1:05"));
}

#[test]
fn idle_without_an_outcome_and_stopped_do_not_claim_a_result() {
    for relation in [AgentRelation::SubAgent, AgentRelation::Collaborator] {
        for (outcome, expected) in [
            (None, AgentStatus::Unknown),
            (Some(TurnOutcome::Cancelled), AgentStatus::Cancelled),
        ] {
            let mut idle = source("rt:child", AgentRun::Idle);
            idle.relation = relation;
            idle.record.outcome = outcome;
            idle.link_output = Some("stale answer".into());
            let rows = agent_rows("parent", vec![idle]);
            assert_eq!(rows.rows[0].status, expected);
            assert_ne!(rows.rows[0].detail, "stale answer");
            assert!(rows.summary.is_empty());
        }
    }
}

#[test]
fn a_waiting_flag_does_not_require_an_already_loaded_question() {
    let rows = agent_rows("parent", vec![source("rt:worker", AgentRun::Waiting)]);
    assert_eq!(rows.rows[0].status, AgentStatus::Waiting);
    assert_eq!(rows.rows[0].detail, "等你处理");
    assert_eq!(rows.summary, "1 个等你");
}
