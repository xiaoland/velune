use super::blocks::claude_failure_kind;
use super::*;

impl NativeSession {
    /// Claude Code announces each retry separately. They describe one request, so they
    /// update one failure card instead of adding a row per attempt.
    pub(super) fn claude_api_retry(&mut self, record: &Value) {
        let count = |key: &str| {
            record[key]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or_default()
        };
        let (attempt, maximum) = (count("attempt"), count("max_retries"));
        self.diagnostic_retry(
            "claude_api_retry",
            Some(u64::from(attempt)),
            Some(
                record["retry_delay_ms"]
                    .as_f64()
                    .unwrap_or_default()
                    .max(0.0) as u64,
            ),
            record["error_status"]
                .as_u64()
                .filter(|status| (100..=599).contains(status)),
        );
        let mut details = Vec::new();
        match record["error_status"].as_u64() {
            Some(status) => details.push(format!("HTTP {status}")),
            None => details.push("没有收到 HTTP 响应（连接失败、中断或超时）。".into()),
        }
        if let Some(code) = record["error"].as_str().filter(|code| *code != "unknown") {
            details.push(format!("Claude Code 错误类型：{code}"));
        }
        let detail = crate::conversation::sanitize_upstream_failure_text(&details.join("\n"));
        if self.compacting {
            self.claude_compaction_status(
                format!("正在压缩上下文，正在重试请求（{attempt}/{maximum}）\n{detail}"),
                false,
                None,
            );
            return;
        }
        let Some(turn) = &self.turn_id else { return };
        let Some(revision) = self.snapshot.as_ref().map(|snapshot| snapshot.revision) else {
            return;
        };
        let id = self
            .claude
            .retry_message_id
            .get_or_insert_with(|| format!("{turn}:retry:{revision}"))
            .clone();
        let failure = claude_failure_kind(
            record,
            &[MessageBlock::Text {
                text: detail.clone(),
            }],
        );
        let delay = std::time::Duration::from_millis(
            record["retry_delay_ms"]
                .as_f64()
                .map_or(0, |delay| delay.max(0.0) as u64),
        );
        let at_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|now| i64::try_from(now.saturating_add(delay).as_millis()).ok())
            .unwrap_or_default();
        // A partial response from the failed request is not evidence of recovery.
        self.claude.stream_can_prove_progress = false;
        self.message(Message {
            id,
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::RuntimeFailure {
                failure,
                detail,
                retry: Some(RuntimeRetry::Waiting {
                    attempt,
                    maximum,
                    at_unix_ms,
                }),
            }],
            completed: true,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
    }

    /// Close the retry card with its outcome, or remove it when a final error replaces it.
    pub(in crate::native) fn claude_settle_retry(&mut self, outcome: Option<RuntimeRetry>) {
        let Some(id) = self.claude.retry_message_id.take() else {
            return;
        };
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if outcome.is_none() {
            if let Some(active) = snapshot.executions.active_record_mut() {
                active.message_ids.retain(|message| message != &id);
            }
            snapshot.messages.retain(|message| message.id != id);
        } else if let Some(MessageBlock::RuntimeFailure { retry, .. }) = snapshot
            .messages
            .iter_mut()
            .find(|message| message.id == id)
            .and_then(|message| message.blocks.first_mut())
        {
            *retry = outcome;
        }
        snapshot.revision += 1;
    }
}
