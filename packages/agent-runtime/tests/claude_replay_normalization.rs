use serde_json::{Value, json};
use velune_agent_runtime::{
    conversation::{MessageBlock, MessageRole, ToolState, TurnOutcome},
    creation::Retained,
    execution::ExecutionTarget,
    history::{HistoryConfig, export_context, read},
    import::{Block, Context, Role},
    version::RuntimeKind,
};
use velune_test_support::TempRoot;

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

struct Fixture(TempRoot);

impl Fixture {
    fn new() -> Self {
        Self(TempRoot::new("claude-replay-normalization"))
    }

    fn config(&self) -> HistoryConfig {
        HistoryConfig {
            kind: RuntimeKind::ClaudeCode,
            execution: ExecutionTarget::Local,
            environment_settings: Default::default(),
            os_home: Some(self.0.to_path_buf()),
            binary: self.0.join("unused-cli"),
            node_binary: self.0.join("unused-node"),
            resources_directory: self.0.to_path_buf(),
            root: self.0.to_path_buf(),
            home: self.0.to_path_buf(),
        }
    }

    fn save(&self, records: &[Value]) {
        std::fs::write(
            self.0.join(format!("{SESSION}.jsonl")),
            records
                .iter()
                .map(|record| format!("{record}\n"))
                .collect::<String>(),
        )
        .unwrap();
    }

    fn export(&self, records: &[Value]) -> Retained<Context> {
        self.save(records);
        export_context(&self.config(), SESSION).unwrap()
    }
}

fn user(id: &str, parent: Option<&str>, content: Value) -> Value {
    json!({"type":"user","uuid":id,"parentUuid":parent,"message":{"role":"user","content":content}})
}

fn assistant(id: &str, parent: &str, message_id: &str, content: Value, stop_reason: &str) -> Value {
    json!({"type":"assistant","uuid":id,"parentUuid":parent,
        "message":{"id":message_id,"role":"assistant","model":"synthetic-model",
            "content":content,"stop_reason":stop_reason}})
}

fn tool_calls(context: &Context) -> Vec<String> {
    context
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| {
            if let Block::ToolCall { id, .. } = block {
                Some(id.clone())
            } else {
                None
            }
        })
        .collect()
}

fn tool_results(context: &Context) -> Vec<(String, bool, Vec<String>)> {
    context
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| {
            if let Block::ToolResult {
                id,
                is_error,
                content,
            } = block
            {
                let text = content
                    .iter()
                    .filter_map(|item| {
                        if let Block::Text { text } = item {
                            Some(text.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                Some((id.clone(), *is_error, text))
            } else {
                None
            }
        })
        .collect()
}

fn text(context: &Context) -> Vec<(Role, String)> {
    context
        .messages
        .iter()
        .flat_map(|message| {
            message.content.iter().filter_map(move |block| {
                if let Block::Text { text } = block {
                    Some((message.role, text.clone()))
                } else {
                    None
                }
            })
        })
        .collect()
}

#[test]
fn same_api_message_chunks_keep_parallel_calls_and_results_complete() {
    let f = Fixture::new();
    let records = [
        user(
            "u",
            None,
            json!([{"type":"text","text":"SYNTHETIC_PROMPT"}]),
        ),
        assistant(
            "a1",
            "u",
            "api-shared",
            json!([
                {"type":"text","text":"SYNTHETIC_PREFIX"},
                {"type":"tool_use","id":"toolu_a","name":"Read","input":{"path":"SYNTHETIC_A"}},
                {"type":"tool_use","id":"toolu_b","name":"Read","input":{"path":"SYNTHETIC_B"}}
            ]),
            "tool_use",
        ),
        user(
            "r-a",
            Some("a1"),
            json!([{
                "type":"tool_result","tool_use_id":"toolu_a","content":"SYNTHETIC_RESULT_A","is_error":false
            }]),
        ),
        assistant(
            "a2",
            "r-a",
            "api-shared",
            json!([
                {"type":"text","text":"SYNTHETIC_CHUNK_WHILE_B_PENDING"}
            ]),
            "tool_use",
        ),
        user(
            "r-b",
            Some("a2"),
            json!([{
                "type":"tool_result","tool_use_id":"toolu_b","content":"SYNTHETIC_RESULT_B","is_error":false
            }]),
        ),
        assistant(
            "answer",
            "r-b",
            "api-final",
            json!([
                {"type":"text","text":"SYNTHETIC_FINAL_ANSWER"}
            ]),
            "end_turn",
        ),
    ];

    let context = f.export(&records);
    assert_eq!(
        context.messages.len(),
        4,
        "SDK replay coalesces same-id chunks across tool results"
    );
    assert_eq!(context.messages[0].role, Role::User);
    assert_eq!(context.messages[1].role, Role::Assistant);
    assert_eq!(context.messages[2].role, Role::User);
    assert_eq!(context.messages[3].role, Role::Assistant);
    assert_eq!(
        tool_calls(&context),
        ["toolu_a".to_owned(), "toolu_b".to_owned()],
        "both calls from the first API message survive"
    );
    assert_eq!(
        tool_results(&context),
        [
            ("toolu_a".into(), false, vec!["SYNTHETIC_RESULT_A".into()]),
            ("toolu_b".into(), false, vec!["SYNTHETIC_RESULT_B".into()]),
        ],
        "the result blocks are emitted together in call-id order"
    );
    let assistant_blocks: Vec<_> = context.messages[1]
        .content
        .iter()
        .map(|block| match block {
            Block::Text { text } => format!("text:{text}"),
            Block::ToolCall { id, .. } => format!("tool_call:{id}"),
            other => panic!("unexpected block in SDK-coalesced assistant message: {other:?}"),
        })
        .collect();
    assert_eq!(
        assistant_blocks,
        [
            "text:SYNTHETIC_PREFIX",
            "text:SYNTHETIC_CHUNK_WHILE_B_PENDING",
            "tool_call:toolu_a",
            "tool_call:toolu_b",
        ]
    );
    assert!(text(&context).contains(&(Role::Assistant, "SYNTHETIC_FINAL_ANSWER".into())));
}

#[test]
fn explicit_interruption_drops_only_its_response_and_refusal_keeps_completed_pair() {
    let interrupted = Fixture::new();
    let records = [
        user(
            "u",
            None,
            json!([{"type":"text","text":"SYNTHETIC_USER_PROMPT"}]),
        ),
        assistant(
            "partial",
            "u",
            "api-interrupted",
            json!([
                {"type":"text","text":"SYNTHETIC_PARTIAL_ASSISTANT_TEXT"},
                {"type":"tool_use","id":"toolu_interrupted","name":"Read","input":{"path":"SYNTHETIC_PATH"}}
            ]),
            "tool_use",
        ),
        {
            let mut record = user(
                "interrupt",
                Some("partial"),
                json!([
                    {"type":"text","text":"[Request interrupted by user]"}
                ]),
            );
            record["promptId"] = json!("synthetic-prompt");
            record["interruptedMessageId"] = json!("api-interrupted");
            record
        },
        assistant(
            "retry-answer",
            "interrupt",
            "api-retry",
            json!([
                {"type":"text","text":"SYNTHETIC_RETRY_ANSWER"}
            ]),
            "end_turn",
        ),
    ];
    let context = interrupted.export(&records);
    assert!(
        tool_calls(&context).is_empty(),
        "only the explicitly interrupted API response is omitted"
    );
    assert!(
        tool_results(&context).is_empty(),
        "interruption does not invent a cancellation result"
    );
    let texts = text(&context);
    assert!(texts.contains(&(Role::User, "SYNTHETIC_USER_PROMPT".into())));
    assert!(texts.contains(&(Role::User, "[Request interrupted by user]".into())));
    assert!(texts.contains(&(Role::Assistant, "SYNTHETIC_RETRY_ANSWER".into())));
    assert!(
        !texts
            .iter()
            .any(|(_, text)| text == "SYNTHETIC_PARTIAL_ASSISTANT_TEXT")
    );

    let refusal = Fixture::new();
    let records = [
        user(
            "u",
            None,
            json!([{"type":"text","text":"SYNTHETIC_REFUSAL_PROMPT"}]),
        ),
        assistant(
            "call",
            "u",
            "api-refused",
            json!([
                {"type":"tool_use","id":"toolu_complete","name":"Read","input":{"path":"SYNTHETIC_COMPLETE_PATH"}}
            ]),
            "tool_use",
        ),
        user(
            "result",
            Some("call"),
            json!([{
                "type":"tool_result","tool_use_id":"toolu_complete","content":"SYNTHETIC_COMPLETED_RESULT","is_error":false
            }]),
        ),
        {
            let mut record = user(
                "refusal-marker",
                Some("result"),
                json!([
                    {"type":"text","text":"SYNTHETIC_SAFETY_MARKER"}
                ]),
            );
            record["isMeta"] = json!(true);
            record["refusedMessageId"] = json!("api-refused");
            record
        },
        assistant(
            "answer",
            "refusal-marker",
            "api-recovered",
            json!([
                {"type":"text","text":"SYNTHETIC_RECOVERED_ANSWER"}
            ]),
            "end_turn",
        ),
    ];
    let context = refusal.export(&records);
    assert_eq!(tool_calls(&context), ["toolu_complete"]);
    assert_eq!(
        tool_results(&context),
        [(
            "toolu_complete".into(),
            false,
            vec!["SYNTHETIC_COMPLETED_RESULT".into()]
        )]
    );
    let texts = text(&context);
    assert!(texts.contains(&(Role::User, "SYNTHETIC_SAFETY_MARKER".into())));
    assert!(texts.contains(&(Role::Assistant, "SYNTHETIC_RECOVERED_ANSWER".into())));
}

#[test]
fn ordinary_user_text_matching_interrupt_marker_is_not_a_cancellation() {
    let f = Fixture::new();
    let records = [
        user(
            "u",
            None,
            json!([{"type":"text","text":"SYNTHETIC_PROMPT"}]),
        ),
        assistant(
            "call",
            "u",
            "api-complete",
            json!([
                {"type":"tool_use","id":"toolu_complete","name":"Read","input":{"path":"SYNTHETIC_PATH"}}
            ]),
            "tool_use",
        ),
        user(
            "result",
            Some("call"),
            json!([{
                "type":"tool_result","tool_use_id":"toolu_complete","content":"SYNTHETIC_RESULT","is_error":false
            }]),
        ),
        {
            let mut record = user(
                "same-text-user-prompt",
                Some("result"),
                json!([
                    {"type":"text","text":"[Request interrupted by user]"}
                ]),
            );
            record["promptId"] = json!("different-prompt");
            record["promptSource"] = json!("human");
            record["turnPosition"] = json!(1);
            record
        },
        assistant(
            "answer",
            "same-text-user-prompt",
            "api-answer",
            json!([
                {"type":"text","text":"SYNTHETIC_ANSWER"}
            ]),
            "end_turn",
        ),
    ];

    let context = f.export(&records);
    assert_eq!(tool_calls(&context), ["toolu_complete"]);
    assert_eq!(tool_results(&context).len(), 1);
    let texts = text(&context);
    assert!(texts.contains(&(Role::User, "[Request interrupted by user]".into())));
    assert!(texts.contains(&(Role::Assistant, "SYNTHETIC_ANSWER".into())));
}

#[test]
fn cold_history_settles_native_tool_interruptions_without_adding_a_user_turn() {
    let fixture = Fixture::new();
    let mut prompt = user("prompt", None, json!("Check the input"));
    prompt["promptId"] = json!("p");
    let call = assistant(
        "call",
        "prompt",
        "reply",
        json!([{"type":"tool_use","id":"tool","name":"Read","input":{"file_path":"/synthetic"}}]),
        "tool_use",
    );
    let mut result = user(
        "result",
        Some("call"),
        json!([
            {"type":"tool_result","tool_use_id":"tool","content":"Cancelled","is_error":true}
        ]),
    );
    result["sourceToolAssistantUUID"] = json!("call");

    for (marker, identity) in [
        ("[Request interrupted by user]", json!({"promptId":"p"})),
        (
            "[Request interrupted by user for tool use]",
            json!({"promptId":"p"}),
        ),
        (
            "[Request interrupted by user for tool use]",
            json!({"interruptedMessageId":"reply"}),
        ),
        (
            "[Request interrupted by user for tool use]",
            json!({"retiredByStop":true}),
        ),
    ] {
        let mut interruption = user(
            "interrupt",
            Some("result"),
            json!([{"type":"text","text":marker}]),
        );
        interruption
            .as_object_mut()
            .unwrap()
            .extend(identity.as_object().unwrap().clone());
        fixture.save(&[prompt.clone(), call.clone(), result.clone(), interruption]);
        let history = read(&fixture.config(), "runtime", SESSION).unwrap();
        assert_eq!(
            history
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["prompt", "call"]
        );
        assert_eq!(history.executions.records.len(), 1);
        assert_eq!(
            history.executions.records[0].outcome,
            Some(TurnOutcome::Cancelled)
        );
        assert!(history.can_resume);
    }

    let mut typed = user(
        "typed",
        Some("result"),
        json!([
            {"type":"text","text":"[Request interrupted by user for tool use]"}
        ]),
    );
    typed["promptId"] = json!("p");
    typed["promptSource"] = json!("human");
    typed["turnPosition"] = json!(1);
    fixture.save(&[prompt, call, result, typed]);
    let history = read(&fixture.config(), "runtime", SESSION).unwrap();
    assert_eq!(history.messages.last().unwrap().role, MessageRole::User);
    assert_eq!(history.executions.records.len(), 2);
}

#[test]
fn cold_history_keeps_task_notifications_tool_context_and_approval_feedback_out_of_user_turns() {
    let fixture = Fixture::new();
    let prompt = user("prompt", None, json!("Check the input"));
    let call = assistant(
        "call",
        "prompt",
        "reply",
        json!([{"type":"tool_use","id":"tool","name":"Read","input":{"file_path":"/synthetic"}}]),
        "tool_use",
    );
    let mut result = user(
        "result",
        Some("call"),
        json!([
            {"type":"tool_result","tool_use_id":"tool","content":"Contents","is_error":false},
            {"type":"text","text":"<system-reminder>Use the isolated worktree.</system-reminder>"},
            {"type":"text","text":"Approval feedback"}
        ]),
    );
    result["sourceToolAssistantUUID"] = json!("call");
    result["holdsPersonsWords"] = json!(true);
    let notification = "<task-notification><task-id>job</task-id><status>completed</status><summary>Task completed</summary></task-notification>";

    for content in [
        json!(notification),
        json!([{"type":"text","text":notification}]),
        json!([{"type":"text","text":notification}, {"type":"text","text":"Additional task context"}]),
    ] {
        let mut task = user("task", Some("result"), content.clone());
        task["origin"] = json!({"kind":"task-notification"});
        task["promptSource"] = json!("system");
        fixture.save(&[prompt.clone(), call.clone(), result.clone(), task]);
        let handoff = export_context(&fixture.config(), SESSION).unwrap();
        assert_eq!(
            handoff
                .messages
                .iter()
                .filter(|m| m.user_input())
                .map(|m| m.source_message_id.as_deref())
                .collect::<Vec<_>>(),
            [Some("prompt")]
        );
        assert!(handoff.messages.iter().any(|m| m.context_only()
            && m.content.iter().any(
                |block| matches!(block, Block::Text { text } if text == "Approval feedback")
            )));
        assert_eq!(tool_results(&handoff).len(), 1);
        let history = read(&fixture.config(), "runtime", SESSION).unwrap();
        let [input, call, context, task] = history.messages.as_slice() else {
            panic!("expected one input, its tool call, context, and the background notification");
        };
        assert_eq!(input.role, MessageRole::User);
        assert_eq!(history.executions.records.len(), 1);
        assert_eq!(context.role, MessageRole::Tool);
        assert_eq!(task.role, MessageRole::Tool);
        assert!(matches!(&call.blocks[0], MessageBlock::Tool {
            state: ToolState::Completed, output: Some(output), ..
        } if output == "Contents"));
        assert_eq!(
            context.blocks,
            [
                MessageBlock::Text {
                    text: "<system-reminder>Use the isolated worktree.</system-reminder>".into()
                },
                MessageBlock::Text {
                    text: "Approval feedback".into()
                },
            ]
        );
        assert!(matches!(&task.blocks[0], MessageBlock::Tool {
            state: ToolState::Completed, output: Some(output), ..
        } if output == "Task completed"));
        if content.as_array().is_some_and(|blocks| blocks.len() == 2) {
            assert_eq!(
                task.blocks[1],
                MessageBlock::Notice {
                    text: "Additional task context".into()
                }
            );
        }
    }
}

fn queued(row: &str, parent: &str, input: &str, delivery: &str) -> Value {
    json!({"type":"attachment","uuid":row,"parentUuid":parent,"attachment":{
        "type":"queued_command","commandMode":"prompt","source_uuid":input,"delivery_id":delivery,
        "prompt":[{"type":"text","text":"same text"}]}})
}

#[test]
fn absorbed_inputs_have_one_execution_one_replay_endpoint_and_distinct_sources() {
    use velune_agent_runtime::history::{
        export_claude_context_through_turn as through, export_context_before,
        export_context_without_many,
    };
    use velune_agent_runtime::import::ContextPurpose;
    let f = Fixture::new();
    let removal = |id: &str, delivery: &str, reason: &str| {
        json!({"type":"queue-operation",
        "operation":"remove","commandUuid":id,"deliveryId":delivery,"reason":reason})
    };
    let mut foreign = queued("foreign", "duplicate", "other", "delivery-x");
    foreign["attachment"]["rowSource"] = json!("remote");
    let mut malformed = queued("malformed", "foreign", "invalid", "delivery-z");
    malformed["attachment"]["prompt"] = json!([{"type":"tool_result","tool_use_id":"unknown"}]);
    let records = [
        user("a", None, json!("same text")),
        removal("b", "one", "absorbed_mid_turn"),
        removal("cancelled", "zero", "cancelled"),
        removal("undelivered", "different", "absorbed_mid_turn"),
        queued("journal1", "a", "b", "one"),
        queued("duplicate", "journal1", "b", "one"),
        foreign,
        malformed,
        queued("cancel", "malformed", "cancelled", "zero"),
        queued("wrong", "cancel", "undelivered", "other"),
        queued("journal2", "wrong", "c", "two"),
        assistant(
            "last",
            "journal2",
            "m1",
            json!([{"type":"text","text":"used all inputs"}]),
            "end_turn",
        ),
        user("next", Some("last"), json!("do not copy")),
    ];
    f.save(&records);
    let config = f.config();
    let read_back = read(&config, "claude", SESSION).unwrap();
    assert_eq!(
        read_back
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c", "last", "next"]
    );
    let work = read_back.executions.record("a").unwrap();
    assert_eq!(work.message_ids, ["a", "b", "c", "last"]);
    assert!(work.has_native_membership());
    assert_eq!(work.replay_through.as_deref(), Some("last"));
    assert_eq!(work.outcome, Some(TurnOutcome::Completed));
    for mid in ["a", "b", "duplicate", "journal2", "undelivered", "invalid"] {
        assert!(
            through(&config, SESSION, mid, None).is_err(),
            "unexpected endpoint {mid}"
        );
    }
    assert!(through(&config, SESSION, "c", Some("stale")).is_err());
    let prefix = through(&config, SESSION, "c", Some("last")).unwrap();
    let ids = |c: &Context| {
        c.messages
            .iter()
            .filter_map(|m| m.source_message_id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&prefix), ["a", "b", "c"]);
    assert_eq!(prefix.messages[1].purpose, ContextPurpose::Steer);
    assert_eq!(prefix.messages[2].purpose, ContextPurpose::Steer);
    assert_eq!(
        ids(&export_context_before(&config, SESSION, "c").unwrap()),
        ["a", "b"]
    );
    assert_eq!(
        ids(&export_context_without_many(&config, SESSION, &["b".into()]).unwrap()),
        ["a", "c", "next"]
    );
}

#[test]
fn labels_from_the_user_and_assistant_survive_even_next_to_real_maintenance() {
    use velune_agent_runtime::history::export_claude_context_through_turn;
    use velune_agent_runtime::import::ContextPurpose;
    let f = Fixture::new();
    let example = "<command-name>/compact</command-name> in a test";
    let output = "<local-command-stdout>example</local-command-stdout>";
    let mut prompt = user("a", None, json!(example));
    prompt["promptSource"] = json!("sdk");
    prompt["turnPosition"] = json!("first");
    let mut meta = user(
        "hint",
        Some("reply"),
        json!("<local-command-caveat>local</local-command-caveat>"),
    );
    meta["isMeta"] = json!(true);
    meta["promptId"] = json!("compact");
    let mut cmd = user(
        "cmd",
        Some("hint"),
        json!("<command-name>/compact</command-name>"),
    );
    cmd["promptId"] = json!("compact");
    let mut summary = user("summary", Some("compact-boundary"), json!("summary"));
    summary["isCompactSummary"] = json!(true);
    let current = f.export(&[
        prompt,assistant("reply","a","m",json!([{"type":"text","text":output}]),"end_turn"),
        meta,cmd,
        json!({"type":"system","subtype":"compact_boundary","logicalParentUuid":"cmd","uuid":"compact-boundary",
            "parentUuid":null,"compactMetadata":{"trigger":"manual"}}),
        summary,user("after",Some("summary"),json!(output)),
    ]);
    let cold = read(&f.config(), "claude", SESSION).unwrap();
    assert_eq!(
        cold.messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "after"]
    );
    assert_eq!(
        cold.executions
            .record("a")
            .unwrap()
            .replay_through
            .as_deref(),
        Some("reply")
    );
    assert_eq!(current.messages[0].purpose, ContextPurpose::Maintenance);
    assert!(current.messages[0].source_message_id.is_none());
    assert_eq!(
        current.messages[1].source_message_id.as_deref(),
        Some("after")
    );
    let old = export_claude_context_through_turn(&f.config(), SESSION, "a", Some("reply")).unwrap();
    assert_eq!(
        text(&old),
        [
            (Role::User, example.to_owned()),
            (Role::Assistant, output.to_owned())
        ]
    );
}

#[test]
fn empty_sdk_continuation_and_literal_placeholder_have_different_membership() {
    let f = Fixture::new();
    let mut initial = user("a", None, json!("question"));
    initial["promptId"] = json!("initial");
    let mut interruption = user(
        "stop",
        Some("a"),
        json!([{"type":"text","text":"[Request interrupted by user]"}]),
    );
    interruption["promptId"] = json!("initial");
    let mut resume = user("resume", Some("stop"), json!("(no content)"));
    let mut literal = user(
        "literal",
        Some("answer"),
        json!([{"type":"text","text":"(no content)"}]),
    );
    for entry in [&mut resume, &mut literal] {
        entry["promptSource"] = json!("sdk");
        entry["turnAttributionKey"] = entry["uuid"].clone();
        entry["turnPosition"] = json!("first");
    }
    let context = f.export(&[
        initial,
        interruption,
        resume,
        assistant(
            "answer",
            "resume",
            "m",
            json!([{"type":"text","text":"resumed"}]),
            "end_turn",
        ),
        literal,
    ]);
    let cold = read(&f.config(), "claude", SESSION).unwrap();
    assert_eq!(cold.executions.records.len(), 2);
    assert_eq!(
        cold.executions.record("a").unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
    assert_eq!(
        context
            .messages
            .iter()
            .filter_map(|m| m.source_message_id.as_deref())
            .collect::<Vec<_>>(),
        ["a", "literal"]
    );
    assert!(context.messages[1].context_only());
}
