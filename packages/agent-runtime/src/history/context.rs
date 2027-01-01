use super::{
    DataRetention, Error, HistoryConfig, NativeResult, Request, Retained, RuntimeKind,
    codex_history,
};
use crate::import::Context;
use serde::Deserialize;

/// Only a cutoff can interrupt a tool call. An omission keeps the rest of
/// the transcript and must validate its tool results as a complete context.
#[derive(Clone, Copy)]
pub(crate) enum ContextExport<'a> {
    Full,
    Before(&'a str),
    ThroughCodexTurn(&'a str),
    Without(&'a [String]),
    WithSummary(&'a str),
}

impl ContextExport<'_> {
    pub(crate) fn parse(self, bytes: &[u8]) -> NativeResult<Context> {
        match self {
            Self::Before(_) | Self::ThroughCodexTurn(_) => Context::parse_before(bytes),
            Self::Full | Self::Without(_) | Self::WithSummary(_) => Context::parse(bytes),
        }
    }

    fn load(self, config: &HistoryConfig, native_id: &str) -> NativeResult<Retained<Context>> {
        if config.kind == RuntimeKind::Codex166 {
            if let Self::WithSummary(summary) = self
                && summary.trim().is_empty()
            {
                return Err(Error::with_code(
                    "portable summary is empty",
                    "invalid_input",
                ));
            }
            return codex_history::export_codex_context(config, native_id, self);
        }
        let request = match self {
            Self::Full => Request::ExportContext {
                native_id,
                before_message_id: None,
                through_message_id: None,
                expected_end: None,
            },
            Self::Before(message) if config.kind == RuntimeKind::ClaudeCode => {
                Request::ExportContext {
                    native_id,
                    before_message_id: Some(message),
                    through_message_id: None,
                    expected_end: None,
                }
            }
            Self::Before(_) | Self::ThroughCodexTurn(_) => {
                return Err(Error::with_code(
                    "此运行时尚未接入历史边界导出",
                    "unsupported",
                ));
            }
            Self::Without(ids) if config.kind == RuntimeKind::ClaudeCode && !ids.is_empty() => {
                Request::ExportContextWithoutMany {
                    native_id,
                    without_message_ids: ids,
                }
            }
            Self::Without(_) => {
                return Err(Error::with_code(
                    "此运行时尚未接入精确消息导出",
                    "unsupported",
                ));
            }
            Self::WithSummary(_) => {
                return Err(Error::with_code(
                    "portable compaction summaries are only supported for Codex",
                    "unsupported",
                ));
            }
        };
        let bytes = request
            .run(config, "")
            .map_err(|error| Error::new(error.full_message()))?;
        self.parse(&bytes)
            .map(|context| Retained::from_parts(context, DataRetention::default()))
    }
}

/// Export model input after native compaction, independently of the UI projection.
pub fn export_context(config: &HistoryConfig, native_id: &str) -> NativeResult<Retained<Context>> {
    ContextExport::Full.load(config, native_id)
}

pub fn export_context_before(
    config: &HistoryConfig,
    native_id: &str,
    message_id: &str,
) -> NativeResult<Retained<Context>> {
    ContextExport::Before(message_id).load(config, native_id)
}

pub fn export_codex_context_through_turn(
    config: &HistoryConfig,
    native_id: &str,
    turn_id: &str,
) -> NativeResult<Retained<Context>> {
    ContextExport::ThroughCodexTurn(turn_id).load(config, native_id)
}

pub fn export_context_without_many(
    config: &HistoryConfig,
    native_id: &str,
    message_ids: &[String],
) -> NativeResult<Retained<Context>> {
    ContextExport::Without(message_ids).load(config, native_id)
}

pub fn export_codex_context_with_summary(
    config: &HistoryConfig,
    native_id: &str,
    summary: &str,
) -> NativeResult<Retained<Context>> {
    ContextExport::WithSummary(summary).load(config, native_id)
}

pub fn export_claude_context_through_turn(
    config: &HistoryConfig,
    native_id: &str,
    message_id: &str,
    expected_end: Option<&str>,
) -> NativeResult<Retained<Context>> {
    if config.kind != RuntimeKind::ClaudeCode {
        return Err(Error::with_code(
            "需要 Claude Code 的原生历史",
            "unsupported",
        ));
    }
    let bytes = Request::ExportContext {
        native_id,
        before_message_id: None,
        through_message_id: Some(message_id),
        expected_end,
    }
    .run(config, "")
    .map_err(|error| Error::new(error.full_message()))?;
    Context::parse_before(&bytes)
        .map(|context| Retained::from_parts(context, DataRetention::default()))
}

pub(crate) fn claude_replay_contains(
    config: &HistoryConfig,
    native_id: &str,
    message_id: &str,
    through_message_id: Option<&str>,
) -> NativeResult<bool> {
    #[derive(Deserialize)]
    struct ReplayBoundary {
        found: bool,
    }
    let bytes = Request::ContainsReplayMessage {
        native_id,
        before_message_id: message_id,
        through_message_id,
    }
    .run(config, "")
    .map_err(|error| Error::new(error.full_message()))?;
    serde_json::from_slice::<ReplayBoundary>(&bytes)
        .map(|boundary| boundary.found)
        .map_err(|error| Error::new(format!("Claude 原生分支检查响应无效：{error}")))
}

#[test]
fn only_cutting_before_a_message_can_close_an_unfinished_call() {
    let unfinished = br#"{"messages":[{"role":"assistant","content":[
        {"type":"tool_call","id":"tool-1","name":"read","arguments":{}}
    ]}]}"#;
    let omitted = ["entry".to_owned()];
    for request in [
        ContextExport::Full,
        ContextExport::Without(&omitted),
        ContextExport::WithSummary("earlier work"),
    ] {
        assert!(request.parse(unfinished).is_err());
    }
    let context = ContextExport::Before("entry").parse(unfinished).unwrap();
    assert!(matches!(
        &context.messages[1].content[..],
        [crate::import::Block::ToolResult { id, is_error: true, .. }] if id == "tool-1"
    ));
}
