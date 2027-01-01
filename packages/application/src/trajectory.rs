use serde_json::{Value, json};
use std::collections::BTreeSet;
use velune_application_api::{TrajectoryExportOptions, TrajectoryExportResult};
use velune_conversation::{
    ConversationSnapshot, MessageBlock, MessageRole, RuntimeKind, ToolState, TurnOutcome,
};

const SCHEMA: &str = "velune.trajectory.v1";

fn source(kind: RuntimeKind) -> &'static str {
    match kind {
        RuntimeKind::ClaudeCode => "claude-code",
        RuntimeKind::Codex166 => "codex",
        RuntimeKind::Pi => "pi",
        RuntimeKind::DeepSeek => "deepseek",
        RuntimeKind::Acp => "acp",
        RuntimeKind::Devin => "devin",
        RuntimeKind::Cohub => "cohub",
    }
}

fn clean(text: &str, redact: bool) -> String {
    if !redact {
        return text.to_owned();
    }
    let mut result = String::new();
    let mut rest = text;
    let token_end = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>');
    let path_end = |c: char| token_end(c) || matches!(c, ')' | ']' | '}');
    while !rest.is_empty() {
        let scheme = |prefix: &str| {
            rest.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        };
        let previous = result.chars().next_back();
        let boundary = previous.is_none_or(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '`'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '='
                        | ':'
                        | ','
                        | ';'
                        | '|'
                )
        });
        let drive_path = matches!(
            rest.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        );
        let posix_path = rest
            .strip_prefix('/')
            .and_then(|path| path.chars().next())
            .is_some_and(|c| !path_end(c));
        if scheme("https://") || scheme("http://") {
            let len = rest.find(token_end).unwrap_or(rest.len());
            result.push_str(&rest[..len]);
            rest = &rest[len..];
        } else if boundary
            && (posix_path || drive_path || rest.starts_with("~/") || scheme("file://"))
        {
            let quoted_end = previous
                .filter(|c| matches!(c, '"' | '\'' | '`'))
                .and_then(|quote| rest.find(quote));
            let len = quoted_end
                .or_else(|| rest.find(path_end))
                .unwrap_or(rest.len());
            result.push_str("<path>");
            rest = &rest[len..];
        } else {
            let c = rest.chars().next().unwrap();
            result.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    result
}

fn json_chars(value: &Value) -> usize {
    value.to_string().chars().count()
}

fn diagnostic_chars(diagnostics: &[String], note: &str) -> usize {
    note.len() + 2 + usize::from(!diagnostics.is_empty())
}

fn truncate_content(record: &mut Value, budget: usize) -> bool {
    let Some(content) = record.get_mut("content") else {
        return false;
    };
    let Value::String(original) = std::mem::take(content) else {
        return false;
    };
    *content = Value::String(String::new());
    let Some(available) = budget.checked_sub(json_chars(record)) else {
        return false;
    };
    let mut used = 0;
    let prefix: String = original
        .chars()
        .take_while(|&c| {
            used += match c {
                '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
                '\0'..='\u{1f}' => 6,
                _ => 1,
            };
            used <= available
        })
        .collect();
    if prefix.is_empty() {
        return false;
    }
    record["content"] = prefix.into();
    true
}

fn shorten(text: String, limit: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= limit {
        return (text, false);
    }
    let mut keep = limit;
    loop {
        let marker = format!("... [truncated {} chars] ...", total - keep);
        let available = limit - marker.len();
        if available >= keep {
            let head: String = text.chars().take(keep.div_ceil(2)).collect();
            let tail: String = text.chars().skip(total - keep / 2).collect();
            return (format!("{head}{marker}{tail}"), true);
        }
        keep = available;
    }
}

pub fn export_snapshot_trajectory(
    snapshot: &ConversationSnapshot,
    runtime_kind: RuntimeKind,
    runtime_name: &str,
    options: &TrajectoryExportOptions,
) -> TrajectoryExportResult {
    let source = source(runtime_kind);
    let clean = |s: &str| clean(s, options.redact_paths);
    let limit = options.max_total_chars.clamp(1024, 200000) as usize;
    let tool_limit = options.max_tool_output_chars.clamp(64, 20000) as usize;
    let mut groups = Vec::new();
    let mut count = 0;
    let mut chars = 0;
    let mut outputs = 0;
    let mut compactions = 0;
    let mut window = None;
    let mut peak: Option<f64> = None;
    let mut tool_count = 0;
    let mut append = |group: Vec<Value>| {
        count += group.len();
        if chars < limit {
            let size = group.iter().map(json_chars).sum::<usize>() + group.len() - 1;
            chars += size + usize::from(!groups.is_empty());
            groups.push((group, size));
        }
    };
    let interrupted_messages: BTreeSet<_> = snapshot
        .executions
        .records
        .iter()
        .filter(|record| {
            matches!(
                record.outcome,
                Some(TurnOutcome::Cancelled | TurnOutcome::Failed)
            )
        })
        .flat_map(|record| record.message_ids.iter().map(String::as_str))
        .collect();
    for message in &snapshot.messages {
        if let Some(usage) = &message.turn_usage {
            window = usage.context_window.or(window);
            if let (Some(tokens), Some(capacity)) = (
                usage.context_tokens,
                usage.context_window.filter(|w| *w > 0),
            ) {
                let ratio = tokens as f64 / capacity as f64;
                peak = Some(peak.map_or(ratio, |p| p.max(ratio)));
            }
        }
        let mut prose = Vec::new();
        let mut reasoning = Vec::new();
        let mut calls = Vec::new();
        let mut results = Vec::new();
        let mut events = Vec::new();
        for block in &message.blocks {
            match block {
                MessageBlock::Text { text } if !text.trim().is_empty() => prose.push(clean(text)),
                MessageBlock::Image { .. } if message.role == MessageRole::User => {
                    prose.push("[image]".into())
                }
                MessageBlock::File { .. } if message.role == MessageRole::User => {
                    prose.push("[file]".into())
                }
                MessageBlock::Reasoning { text }
                    if options.include_reasoning && !text.trim().is_empty() =>
                {
                    reasoning.push(clean(text))
                }
                MessageBlock::Tool {
                    title,
                    state,
                    interrupted,
                    output,
                    ..
                } => {
                    tool_count += 1;
                    let id = format!("call_{tool_count}");
                    let name = shorten(
                        clean(title)
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                        128,
                    )
                    .0;
                    calls.push(json!({"id":id,"name":name}));
                    let (content, cut) =
                        shorten(clean(output.as_deref().unwrap_or_default()), tool_limit);
                    outputs += usize::from(cut);
                    let mut tool =
                        json!({"role":"tool","tool_call_id":id,"name":name,"content":content});
                    match state {
                        ToolState::Completed => tool["ok"] = true.into(),
                        ToolState::Failed
                            if !interrupted
                                && (output.is_some()
                                    || !interrupted_messages.contains(message.id.as_str())) =>
                        {
                            tool["ok"] = false.into();
                        }
                        _ => {}
                    }
                    results.push(tool);
                }
                MessageBlock::ContextCompaction { text } => {
                    compactions += 1;
                    events.push(json!({"role":"compaction","content":clean(text),"timestamp_ms":message.timestamp_unix_ms}));
                }
                MessageBlock::Notice { text } => {
                    events.push(json!({"role":"observation","kind":"notice","content":clean(text)}))
                }
                MessageBlock::RuntimeFailure { detail, .. } => events.push(
                    json!({"role":"observation","kind":"runtime_failure","content":clean(detail)}),
                ),
                _ => {}
            }
        }
        let content = prose.join("\n");
        if message.role == MessageRole::User && !content.is_empty() {
            append(vec![
                json!({"role":"user","content":content,"timestamp_ms":message.timestamp_unix_ms}),
            ]);
        }
        if !calls.is_empty()
            || message.role == MessageRole::Assistant
                && (!content.is_empty() || !reasoning.is_empty())
        {
            let mut assistant = json!({"role":"assistant","content":content,"tool_calls":calls});
            if !reasoning.is_empty() {
                assistant["reasoning"] = reasoning.join("\n").into()
            }
            results.insert(0, assistant);
            append(results);
        }
        for event in events {
            append(vec![event]);
        }
    }
    let exported_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut meta = json!({
        "schema_version": SCHEMA,
        "source": source,
        "runtime_name": clean(runtime_name),
        "exported_at_ms": exported_at_ms,
        "message_count": snapshot.messages.len(),
        "context_window": window,
        "peak_context_ratio": peak,
        "compaction_count": compactions,
        "options": options,
    });
    let mut diagnostics = Vec::new();
    if outputs > 0 {
        diagnostics.push(format!("{outputs} tool outputs truncated"))
    }
    if meta.to_string().chars().count() + 192 > limit {
        meta["runtime_name"] = shorten(clean(runtime_name), 64).0.into();
        diagnostics.push("runtime name truncated".to_owned());
    }
    let base = serde_json::to_string(&json!({"meta":meta,"records":[],"diagnostics":diagnostics}))
        .unwrap()
        .chars()
        .count();
    let omitted_note =
        |omitted| format!("{omitted} trailing records omitted due to max_total_chars");
    let mut records = Vec::new();
    let mut remaining = limit - base;
    let fits_all = chars <= remaining;
    for (mut group, size) in groups {
        let separator = usize::from(!records.is_empty());
        let omitted = count - records.len() - group.len();
        let reserve = if !fits_all && omitted > 0 {
            diagnostic_chars(&diagnostics, &omitted_note(omitted))
        } else {
            0
        };
        if size + separator + reserve <= remaining {
            remaining -= size + separator;
            records.extend(group);
            continue;
        }
        let cut = "record content truncated due to max_total_chars";
        let reserve = reserve + usize::from(omitted > 0 && diagnostics.is_empty());
        let budget =
            remaining.checked_sub(separator + reserve + diagnostic_chars(&diagnostics, cut));
        if group.len() == 1
            && let Some(budget) = budget
            && truncate_content(&mut group[0], budget)
        {
            records.extend(group);
            diagnostics.push(cut.to_owned());
        }
        break;
    }
    if count > records.len() {
        diagnostics.push(omitted_note(count - records.len()));
    }
    let json =
        serde_json::to_string(&json!({"meta":meta,"records":records,"diagnostics":diagnostics}))
            .unwrap();
    TrajectoryExportResult {
        schema_version: SCHEMA.into(),
        source: source.into(),
        record_count: records.len() as u32,
        approx_tokens: (json.chars().count() / 4) as u32,
        json,
        truncated: !diagnostics.is_empty(),
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(blocks: Value) -> ConversationSnapshot {
        serde_json::from_value(json!({
            "revision": 1,
            "conversation": {"id":"a","runtimeId":"r","title":{"source":"untitled"}},
            "contextRuntimeId":"r",
            "runState":"idle",
            "messages":[{"role":"assistant","id":"m","completed":true,"blocks":blocks}],
            "transcriptItems":[],
            "transcriptOutline":[],
            "transcriptMessageIdentities":[],
            "actions":{"canSend":true,"canSwitch":true,"canCancel":false}
        }))
        .unwrap()
    }
    #[test]
    fn source_reasoning_and_authoritative_tool_status() {
        let mut blocks = vec![json!({"kind":"reasoning","text":"private"})];
        for state in ["pending", "running", "completed", "failed"] {
            blocks.push(json!({"kind":"tool","state":state,"title":"cmd","output":"failed","toolID":"secret-acp-id"}));
        }
        let snapshot = snapshot(json!(blocks));
        for (kind, name) in [
            (RuntimeKind::Pi, "pi"),
            (RuntimeKind::Codex166, "codex"),
            (RuntimeKind::ClaudeCode, "claude-code"),
            (RuntimeKind::Acp, "acp"),
            (RuntimeKind::Devin, "devin"),
            (RuntimeKind::DeepSeek, "deepseek"),
            (RuntimeKind::Cohub, "cohub"),
        ] {
            for include in [false, true] {
                let options = serde_json::from_value(json!({"includeReasoning":include})).unwrap();
                let result = export_snapshot_trajectory(&snapshot, kind, "runtime", &options);
                assert_eq!(result.source, name);
                assert!(!result.json.contains("secret-acp-id"));
                let parsed: Value = serde_json::from_str(&result.json).unwrap();
                let records = &parsed["records"];
                assert_eq!(
                    records[0].get("reasoning"),
                    include.then(|| json!("private")).as_ref()
                );
                for (i, ok) in [None, None, Some(true), Some(false)]
                    .into_iter()
                    .enumerate()
                {
                    assert_eq!(records[i + 1].get("ok"), ok.map(Value::Bool).as_ref());
                    let id = format!("call_{}", i + 1);
                    assert_eq!(records[0]["tool_calls"][i]["id"], id);
                    assert_eq!(records[i + 1]["tool_call_id"], id);
                }
            }
        }
    }

    #[test]
    fn interrupted_tools_require_native_result_evidence() {
        let options = serde_json::from_value(json!({})).unwrap();
        for outcome in [TurnOutcome::Cancelled, TurnOutcome::Failed] {
            let mut view = snapshot(json!([
                {"kind":"tool","state":"failed","title":"interrupted"},
                {"kind":"tool","state":"failed","title":"confirmed","output":"native error"},
                {"kind":"tool","state":"failed","title":"partial","output":"unfinished result","interrupted":true}
            ]));
            view.executions.history(
                "turn".into(),
                velune_conversation::ExecutionKind::UserTurn,
                vec!["m".into()],
                Some(outcome),
            );
            let result = export_snapshot_trajectory(&view, RuntimeKind::Pi, "Pi", &options);
            let value: Value = serde_json::from_str(&result.json).unwrap();
            assert!(value["records"][1].get("ok").is_none());
            assert_eq!(value["records"][2]["ok"], false);
            assert!(value["records"][3].get("ok").is_none());
        }
    }
    #[test]
    fn exports_user_images_maintenance_events_and_usage_metadata() {
        let mut view = snapshot(json!([]));
        view.messages = serde_json::from_value(json!([
            {"id":"a","role":"user","completed":true,"timestamp_unix_ms":7,
             "blocks":[{"kind":"text","text":"look"},{"kind":"image","source":{"kind":"data","data":"secret"}}],
             "turn_usage":{"contextTokens":90,"contextWindow":100}},
            {"id":"b","role":"system","completed":true,"timestamp_unix_ms":8,
             "blocks":[{"kind":"contextCompaction","text":"summary"},{"kind":"notice","text":"note"},
                       {"kind":"runtimeFailure","failure":"other","detail":"failure"}]},
            {"id":"c","role":"user","completed":true,"blocks":[{"kind":"text","text":"  "}],
             "turn_usage":{"contextTokens":50,"contextWindow":200}}
        ])).unwrap();
        let result = export_snapshot_trajectory(
            &view,
            RuntimeKind::Pi,
            "My Pi",
            &serde_json::from_value(json!({})).unwrap(),
        );
        let value: Value = serde_json::from_str(&result.json).unwrap();
        assert_eq!(
            value["records"],
            json!([
                {"role":"user","content":"look\n[image]","timestamp_ms":7},
                {"role":"compaction","content":"summary","timestamp_ms":8},
                {"role":"observation","kind":"notice","content":"note"},
                {"role":"observation","kind":"runtime_failure","content":"failure"}
            ])
        );
        assert_eq!(value["meta"]["context_window"], 200);
        assert_eq!(value["meta"]["peak_context_ratio"], 0.9);
        assert_eq!(value["meta"]["compaction_count"], 1);
        assert_eq!(value["meta"]["message_count"], 3);
        assert_eq!(result.record_count, 4);
    }

    #[test]
    fn redacts_paths_and_preserves_urls() {
        let text = r"/Users/me/repo /Volumes/disk/work C:\Users\me\work /private/tmp/a /home/me/a https://example.org/Users/me/path";
        assert_eq!(
            clean(text, true),
            "<path> <path> <path> <path> <path> https://example.org/Users/me/path"
        );
        assert_eq!(clean(text, false), text);
        assert_eq!(
            clean(r#"open "/Volumes/Work SSD/private/file" now"#, true),
            r#"open "<path>" now"#
        );
        let paths = r"/tmp/a /mnt/a /var/a /etc/a /opt/a /Users/a /home/a /Volumes/a /private/a /Applications/a /System/a /Library/a /root/a /srv/a /workspace/a /workspaces/a /custom/a ~/a file:///tmp/a file://host/home/a z:\\work\\file Z:\work\file d:/work/file";
        assert_eq!(clean(paths, true), vec!["<path>"; 23].join(" "));
        let urls = "http://[::1]/tmp/file https://example.org/a?url=file:///tmp/b&path=C:/work/c";
        assert_eq!(clean(urls, true), urls);
        assert_eq!(
            clean("relative/path (--file=/tmp/one)", true),
            "relative/path (--file=<path>)"
        );
    }
    #[test]
    fn unicode_output_and_total_size_limits() {
        let block = json!({"kind":"tool","title":"run","state":"completed","output":format!("首{}尾","😊".repeat(500))});
        let snapshot = snapshot(json!(vec![block; 20]));
        let mut options: TrajectoryExportOptions =
            serde_json::from_value(json!({"maxToolOutputChars":1})).unwrap();
        let result = export_snapshot_trajectory(&snapshot, RuntimeKind::Pi, "runtime", &options);
        let parsed: Value = serde_json::from_str(&result.json).unwrap();
        let output = parsed["records"][1]["content"].as_str().unwrap();
        assert!(
            output.starts_with('首')
                && output.ends_with('尾')
                && output.contains("truncated")
                && output.chars().count() <= 64
        );
        assert!(!result.diagnostics.is_empty());
        options.max_total_chars = 10;
        let result = export_snapshot_trajectory(&snapshot, RuntimeKind::Pi, "runtime", &options);
        assert!(result.truncated && result.json.chars().count() <= 1024);
        assert!(result.diagnostics.contains(&format!(
            "{} trailing records omitted due to max_total_chars",
            21 - result.record_count
        )));
        assert_eq!(result.approx_tokens, result.json.chars().count() as u32 / 4);
    }

    #[test]
    fn total_budget_keeps_tool_calls_and_results_atomic() {
        let mut view = snapshot(json!([
            {"kind":"tool","title":"run","state":"completed","output":"short"},
            {"kind":"notice","text":"interleaved"},
            {"kind":"tool","title":"next","state":"completed","output":"x".repeat(800)}
        ]));
        let mut user = view.messages[0].clone();
        user.role = MessageRole::User;
        user.blocks = vec![MessageBlock::Text {
            text: "prompt".into(),
        }];
        view.messages.insert(0, user);
        let options = serde_json::from_value(json!({"maxTotalChars":1024})).unwrap();
        let export = export_snapshot_trajectory(&view, RuntimeKind::Pi, "Pi", &options);
        assert!(export.truncated);
        assert_eq!(export.record_count, 1);
        assert!(export.json.chars().count() <= 1024);
        let options = serde_json::from_value(json!({"maxTotalChars":4096})).unwrap();
        let export = export_snapshot_trajectory(&view, RuntimeKind::Pi, "Pi", &options);
        let value: Value = serde_json::from_str(&export.json).unwrap();
        let records = value["records"].as_array().unwrap();
        assert_eq!(
            records[2]["tool_call_id"],
            records[1]["tool_calls"][0]["id"]
        );
        assert_eq!(
            records[3]["tool_call_id"],
            records[1]["tool_calls"][1]["id"]
        );
        assert_eq!(records[4]["role"], "observation");
    }

    #[test]
    fn total_budget_trims_a_long_first_prompt_with_escaped_unicode_content() {
        let prompt = "提示😊\"\\\n\u{0001}".repeat(6_000);
        let mut view = snapshot(json!([{"kind":"text","text":prompt}]));
        view.messages[0].role = MessageRole::User;
        let options = serde_json::from_value(json!({"maxTotalChars":32000})).unwrap();
        let export = export_snapshot_trajectory(&view, RuntimeKind::Pi, "Pi", &options);
        assert!(export.truncated);
        assert_eq!(export.record_count, 1);
        assert!((31_995..=32_000).contains(&export.json.chars().count()));
        let value: Value = serde_json::from_str(&export.json).unwrap();
        let exported_prompt = value["records"][0]["content"].as_str().unwrap();
        assert!(!exported_prompt.is_empty() && exported_prompt.len() < prompt.len());
        assert!(prompt.starts_with(exported_prompt));
        assert!(export.diagnostics[0].contains("content truncated"));
    }

    #[test]
    fn total_budget_does_not_reserve_diagnostics_when_every_record_fits() {
        let mut view = snapshot(json!([
            {"kind":"text","text":"x".repeat(1000)},
            {"kind":"notice","text":"ok"}
        ]));
        let mut options: TrajectoryExportOptions =
            serde_json::from_value(json!({"maxTotalChars":4096})).unwrap();
        let export = export_snapshot_trajectory(&view, RuntimeKind::Pi, "Pi", &options);
        let size = export.json.chars().count();
        let MessageBlock::Text { text } = &mut view.messages[0].blocks[0] else {
            panic!("text block");
        };
        text.truncate(text.len() - (size - 1024));
        options.max_total_chars = 1024;
        let export = export_snapshot_trajectory(&view, RuntimeKind::Pi, "Pi", &options);
        assert!(!export.truncated);
        assert_eq!(export.record_count, 2);
        assert_eq!(export.json.chars().count(), 1024);
    }
}
