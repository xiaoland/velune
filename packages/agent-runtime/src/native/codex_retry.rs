use super::*;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAXIMUM: u32 = 5;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_EARLY_RECORDS: usize = 128;

#[derive(Default)]
pub(super) enum Phase {
    #[default]
    Running,
    Waiting {
        deadline: Instant,
        at_unix_ms: i64,
    },
    Starting {
        request: u64,
        deadline: Instant,
        cancelled: bool,
    },
    Stopping {
        request: u64,
        deadline: Option<Instant>,
    },
    Ended(Option<RuntimeRetry>),
}

#[derive(Default)]
pub(super) struct Retry {
    pub(super) attempts: u32,
    pub(super) phase: Phase,
    pub(super) native: bool,
    pub(super) native_view: Option<RuntimeRetry>,
    pub(super) native_reconnects: u32,
    pub(super) model: codex::CodexModelRequest,
    pub(super) effort: Option<String>,
    pub(super) permission_mode: Option<String>,
    pub(super) early: Vec<Retained<Value>>,
    pub(super) started: Option<String>,
    pub(super) interrupt: Option<(u64, Option<Instant>)>,
}

fn delay(attempt: u32) -> Option<Duration> {
    (1..=MAXIMUM)
        .contains(&attempt)
        .then(|| Duration::from_secs(2_u64.pow(attempt)))
}

impl Retry {
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Waiting { deadline, .. } | Phase::Starting { deadline, .. } => Some(deadline),
            Phase::Stopping { deadline, .. } => deadline,
            Phase::Running | Phase::Ended(_) => None,
        }
    }

    pub(super) fn can_steer(&self) -> bool {
        matches!(self.phase, Phase::Running)
    }
    fn view(&self) -> Option<RuntimeRetry> {
        match &self.phase {
            Phase::Waiting { at_unix_ms, .. } => Some(RuntimeRetry::Waiting {
                attempt: self.attempts,
                maximum: MAXIMUM,
                at_unix_ms: *at_unix_ms,
            }),
            Phase::Ended(view) => view.clone(),
            _ if self.native => self.native_view.clone(),
            _ if self.attempts > 0 => Some(RuntimeRetry::Attempted {
                attempt: self.attempts,
                maximum: MAXIMUM,
            }),
            _ => None,
        }
    }
}

impl NativeSession {
    pub(super) fn codex_native_retry_progress(&mut self) {
        if self.codex.retry.native_view != Some(RuntimeRetry::Native) {
            return;
        }
        self.codex.retry.native_view = Some(RuntimeRetry::Recovered);
        self.codex_retry_view();
    }

    pub(super) fn codex_retry_transient(&mut self, message: &mut Message) -> bool {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.run_state == RunState::Stopping)
            || self.compacting
            || self.codex.retry.native
            || matches!(self.codex.retry.phase, Phase::Stopping { .. })
            || !message.blocks.iter().any(|b| {
                matches!(
                    b,
                    MessageBlock::RuntimeFailure {
                        failure: RuntimeFailureKind::ServerOverloaded
                            | RuntimeFailureKind::RateLimited,
                        ..
                    }
                )
            })
        {
            return false;
        }
        let attempt = self.codex.retry.attempts + 1;
        let Some(wait) = delay(attempt) else {
            self.codex.retry.phase = Phase::Ended(Some(RuntimeRetry::Exhausted {
                attempts: self.codex.retry.attempts,
            }));
            return false;
        };
        let reason = if message.blocks.iter().any(|block| {
            matches!(
                block,
                MessageBlock::RuntimeFailure {
                    failure: RuntimeFailureKind::RateLimited,
                    ..
                }
            )
        }) {
            "rate_limited"
        } else {
            "server_overloaded"
        };
        self.diagnostic_retry(
            reason,
            Some(attempt as u64),
            Some(wait.as_millis() as u64),
            None,
        );
        self.codex.retry.attempts = attempt;
        let at_unix_ms = (SystemTime::now() + wait)
            .duration_since(UNIX_EPOCH)
            .map_or(0, |v| v.as_millis() as i64);
        self.codex.retry.phase = Phase::Waiting {
            deadline: Instant::now() + wait,
            at_unix_ms,
        };
        self.turn_id = None;
        self.codex.activity.clear_foreground();
        self.running();
        true
    }

    pub(super) fn codex_poll_retry(&mut self) -> Result<()> {
        match self.codex.retry.phase {
            Phase::Waiting { deadline, .. } if Instant::now() >= deadline => {
                let input = crate::TurnInput {
                    text: String::new(),
                    images: vec![],
                    effort: self.codex.retry.effort.clone(),
                    permission_mode: self.codex.retry.permission_mode.clone(),
                };
                let params = self.codex_turn_params(&input, &self.codex.retry.model, true)?;
                let deadline = Instant::now() + RESPONSE_TIMEOUT;
                let request = self.rpc.enqueue_request("turn/start", &params, deadline)?;
                self.codex.retry.native = false;
                self.codex.retry.started = None;
                self.codex.retry.phase = Phase::Starting {
                    request,
                    deadline,
                    cancelled: false,
                };
            }
            Phase::Starting { deadline, .. }
            | Phase::Stopping {
                deadline: Some(deadline),
                ..
            } if Instant::now() >= deadline => {
                self.notice("Codex 恢复控制请求未在期限内确认；已停止自动恢复，未重新派发。 ");
                return Err(Error::new("Codex 恢复控制请求超时"));
            }
            _ => {}
        }
        self.codex_retry_view();
        Ok(())
    }

    pub(super) fn codex_recovery_record(&mut self, record: &Value) -> Result<bool> {
        if record.get("method").is_none() {
            let Some(id) = record["id"].as_u64() else {
                return Ok(false);
            };
            if matches!(self.codex.retry.phase, Phase::Ended(_)) {
                return Ok(true);
            }
            if self
                .codex
                .retry
                .interrupt
                .is_some_and(|(request, _)| request == id)
            {
                if record.get("error").is_some() {
                    return Err(Error::new(format!("Codex 未确认停止：{}", record["error"])));
                }
                self.codex.retry.interrupt = Some((id, None));
                if let Phase::Stopping { deadline, .. } = &mut self.codex.retry.phase {
                    *deadline = None;
                }
                self.codex_mark_stopping();
                return Ok(true);
            }
            match self.codex.retry.phase {
                Phase::Starting {
                    request, cancelled, ..
                } if id == request => {
                    if record.get("error").is_some() {
                        self.codex_recovery_failure_notice(format!(
                            "Codex 拒绝恢复请求：{}",
                            record["error"]
                        ));
                        self.codex_end_recovery(Some(TurnOutcome::Failed), false);
                        self.finish_turn(RunState::Failed)?;
                        return Ok(true);
                    }
                    let turn = record["result"]["turn"]["id"]
                        .as_str()
                        .ok_or_else(|| Error::new("Codex 恢复应答缺少轮次身份"))?;
                    self.codex_bind_recovery_turn(turn)?;
                    self.codex.retry.phase = Phase::Running;
                    if cancelled {
                        self.codex_interrupt_recovery()?;
                    }
                    self.codex_replay_early()?;
                    return Ok(true);
                }
                Phase::Stopping { request, .. } if id == request => {
                    if record.get("error").is_some() {
                        return Err(Error::new(format!("Codex 未确认停止：{}", record["error"])));
                    }
                    self.codex.retry.phase = Phase::Stopping {
                        request,
                        deadline: None,
                    };
                    self.codex_mark_stopping();
                    return Ok(true);
                }
                _ => return Ok(false),
            }
        }
        let params = &record["params"];
        if params["threadId"]
            .as_str()
            .is_some_and(|id| Some(id) != self.native_id.as_deref())
        {
            return Ok(false);
        }
        if let Phase::Starting { cancelled, .. } = self.codex.retry.phase {
            if record["method"] == "turn/started" {
                let turn = params["turn"]["id"]
                    .as_str()
                    .ok_or_else(|| Error::new("Codex 恢复通知缺少轮次身份"))?;
                self.codex_bind_recovery_turn(turn)?;
                if cancelled {
                    self.codex_send_early_interrupt()?;
                }
                self.codex_replay_early()?;
            } else if self.turn_id.is_none()
                && (params["turnId"].is_string() || record["method"] == "turn/completed")
            {
                if self.codex.retry.early.len() >= MAX_EARLY_RECORDS {
                    return Err(Error::new("Codex 恢复通知在身份确认前超出上限"));
                }
                self.codex
                    .retry
                    .early
                    .push(Retained::from_parts(record.clone(), self.data.branch()));
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn codex_bind_recovery_turn(&mut self, turn: &str) -> Result<()> {
        if self
            .codex
            .retry
            .started
            .as_deref()
            .is_some_and(|id| id != turn)
        {
            return Err(Error::new("Codex 恢复应答与通知的轮次身份不一致"));
        }
        self.data.retain(DataOwner::Turn);
        self.codex.retry.started = Some(turn.into());
        self.codex_bind_turn(turn);
        Ok(())
    }

    fn codex_replay_early(&mut self) -> Result<()> {
        for record in std::mem::take(&mut self.codex.retry.early) {
            self.codex_receive_record(record)?;
        }
        Ok(())
    }

    fn codex_send_early_interrupt(&mut self) -> Result<()> {
        if self.codex.retry.interrupt.is_some() {
            return Ok(());
        }
        let turn = self
            .turn_id
            .as_deref()
            .ok_or_else(|| Error::new("Codex 未确认恢复轮次"))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let request = self.rpc.enqueue_request_with_class(
            "turn/interrupt",
            &json!({"threadId":self.native_id,"turnId":turn}),
            crate::transport::WriteClass::ProtocolReplyCancel,
            deadline,
        )?;
        self.codex.retry.interrupt = Some((request, Some(deadline)));
        Ok(())
    }

    fn codex_interrupt_recovery(&mut self) -> Result<()> {
        if let Some((request, deadline)) = self.codex.retry.interrupt {
            self.codex.retry.phase = Phase::Stopping { request, deadline };
        } else {
            let turn = self
                .turn_id
                .as_deref()
                .ok_or_else(|| Error::new("Codex 未确认恢复轮次"))?;
            let deadline = Instant::now() + RESPONSE_TIMEOUT;
            let request = self.rpc.enqueue_request_with_class(
                "turn/interrupt",
                &json!({"threadId":self.native_id,"turnId":turn}),
                crate::transport::WriteClass::ProtocolReplyCancel,
                deadline,
            )?;
            self.codex.retry.phase = Phase::Stopping {
                request,
                deadline: Some(deadline),
            };
        }
        Ok(())
    }

    pub(super) fn codex_cancel_recovery(&mut self) -> Result<()> {
        match &mut self.codex.retry.phase {
            Phase::Waiting { .. } => {
                self.codex_end_recovery(Some(TurnOutcome::Cancelled), false);
                return self.finish_turn(RunState::Idle);
            }
            Phase::Starting { cancelled, .. } => {
                *cancelled = true;
                if self.turn_id.is_some() {
                    self.codex_send_early_interrupt()?;
                }
            }
            Phase::Stopping { .. } | Phase::Ended(_) => return Ok(()),
            Phase::Running => self.codex_interrupt_recovery()?,
        }
        self.codex_mark_stopping();
        self.codex_retry_view();
        Ok(())
    }

    pub(super) fn codex_recovery_failure_notice(&mut self, detail: String) {
        if self
            .snapshot
            .as_ref()
            .and_then(|s| s.executions.current.as_ref())
            .is_none_or(|a| a.ended)
        {
            return;
        }
        self.message(Message {
            id: format!(
                "codex-recovery-failure-{}",
                self.snapshot.as_ref().map_or(0, |s| s.revision)
            ),
            role: MessageRole::System,
            completed: true,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::RuntimeFailure {
                failure: RuntimeFailureKind::Other,
                detail,
                retry: None,
            }],
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
    }

    pub(super) fn codex_end_recovery(&mut self, outcome: Option<TurnOutcome>, exhausted: bool) {
        if self
            .snapshot
            .as_ref()
            .and_then(|s| s.executions.current.as_ref())
            .is_some_and(|a| a.ended)
        {
            return;
        }
        let view = if exhausted {
            Some(RuntimeRetry::Exhausted {
                attempts: self.codex.retry.attempts,
            })
        } else {
            match outcome {
                Some(TurnOutcome::Completed) => Some(RuntimeRetry::Recovered),
                Some(TurnOutcome::Cancelled) => Some(RuntimeRetry::Cancelled),
                _ => None,
            }
        };
        self.codex.retry.phase = Phase::Ended(view);
        self.codex.retry.early.clear();
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.finish(outcome);
        }
        self.codex_retry_view();
    }

    pub(super) fn codex_retry_view(&mut self) {
        let view = self.codex.retry.view();
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let Some(ids) = snapshot.executions.current.as_ref().and_then(|activity| {
            snapshot
                .executions
                .records
                .iter()
                .find(|record| record.id == activity.execution_id)
                .map(|execution| execution.message_ids.clone())
        }) else {
            return;
        };
        let mut failures: Vec<(&mut String, &mut Option<RuntimeRetry>)> = snapshot
            .messages
            .iter_mut()
            .filter(|message| ids.contains(&message.id))
            .flat_map(|message| message.blocks.iter_mut())
            .filter_map(|block| match block {
                MessageBlock::RuntimeFailure { detail, retry, .. } => Some((detail, retry)),
                _ => None,
            })
            .collect();
        let Some((latest_detail, latest_retry)) = failures.pop() else {
            return;
        };
        let mut changed = false;
        for (detail, retry) in failures {
            let settled = match retry {
                Some(RuntimeRetry::Waiting {
                    attempt, maximum, ..
                }) => Some(RuntimeRetry::Attempted {
                    attempt: *attempt,
                    maximum: *maximum,
                }),
                Some(RuntimeRetry::Native) => None,
                _ => continue,
            };
            settle(detail, retry, settled);
            changed = true;
        }
        if *latest_retry != Some(RuntimeRetry::Recovered) && *latest_retry != view {
            settle(latest_detail, latest_retry, view);
            changed = true;
        }
        if changed {
            snapshot.revision += 1;
        }
    }
}

fn settle(detail: &mut String, retry: &mut Option<RuntimeRetry>, view: Option<RuntimeRetry>) {
    if *retry == Some(RuntimeRetry::Native)
        && view != Some(RuntimeRetry::Native)
        && let Some(raw) = detail.strip_suffix(super::codex::NATIVE_RETRY_DETAIL)
    {
        *detail = raw.to_owned();
    }
    *retry = view;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overload_backoff_is_bounded_and_exponential() {
        assert_eq!(
            (1..=5)
                .map(|n| delay(n).unwrap().as_secs())
                .collect::<Vec<_>>(),
            vec![2, 4, 8, 16, 32]
        );
        assert!(delay(6).is_none());
        assert!(delay(0).is_none());
    }
}

#[cfg(all(test, unix))]
mod protocol_tests;
