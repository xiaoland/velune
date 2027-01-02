use super::*;
use crate::conversation::{
    ConversationSnapshot, ConversationSummary, ExecutionKind, FailureNotice, MessageBlock,
    MessageRole, NativeFailureActivity, RuntimeFailureKind, RuntimeRetry, TurnOutcome,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct FailureNotices {
    observed: HashMap<String, Observation>,
    retired: HashSet<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct Observation {
    id: String,
    occurred_at: Option<i64>,
    execution_id: Option<String>,
    decision: Decision,
    upstream: Option<(RuntimeFailureKind, crate::Failure)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Terminal,
    Retrying,
    Dismissed,
    Recovered,
}

impl Decision {
    fn code(self) -> &'static str {
        match self {
            Self::Terminal => "execution_failed",
            Self::Retrying => "execution_retrying",
            Self::Dismissed => "failure_dismissed",
            Self::Recovered => "execution_recovered",
        }
    }

    fn visible(self) -> bool {
        matches!(self, Self::Terminal | Self::Retrying)
    }
}

pub(super) fn failure_id(conversation: &str, event: &str) -> String {
    // Native message IDs survive replay. Delivery generations and retry
    // phases can change while we are still observing the same error.
    let key = (conversation, event);
    let hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&key).expect("failure identity"))
    );
    format!(
        "{}-{}-{}-{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[12..16],
        &hash[16..20],
        &hash[20..32]
    )
    .to_ascii_uppercase()
}

fn generic_upstream_detail(detail: &str) -> bool {
    matches!(
        detail,
        "Pi 请求失败（上游未提供错误详情）。"
            | "Codex 执行失败（上游未提供错误详情）。"
            | "Claude Code 执行失败（上游未提供错误详情）。"
    )
}

struct Candidate {
    notice: FailureNotice,
    occurred_at: Option<i64>,
    recovered: bool,
    pending: bool,
    execution_id: Option<String>,
}

fn transcript_candidate(snapshot: &ConversationSnapshot) -> Option<Candidate> {
    let records = &snapshot.executions.records;
    let current = snapshot.executions.current.as_ref().and_then(|activity| {
        records.iter().find(|record| {
            record.id == activity.execution_id && record.kind == ExecutionKind::UserTurn
        })
    });
    let latest = current.or_else(|| {
        records
            .iter()
            .rev()
            .find(|record| record.kind == ExecutionKind::UserTurn)
    });
    let outcome = latest.and_then(|record| record.outcome);
    let conversation = &snapshot.conversation;
    for message in snapshot
        .messages
        .iter()
        .rev()
        .take_while(|message| message.role != MessageRole::User)
    {
        let Some((failure, detail, retry)) =
            message.blocks.iter().rev().find_map(|block| match block {
                MessageBlock::RuntimeFailure {
                    failure,
                    detail,
                    retry,
                } => Some((*failure, detail, retry)),
                _ => None,
            })
        else {
            continue;
        };
        let active = matches!(
            retry,
            Some(
                RuntimeRetry::Native
                    | RuntimeRetry::Waiting { .. }
                    | RuntimeRetry::Attempted { .. }
            )
        );
        let execution = records
            .iter()
            .find(|record| {
                record.kind == ExecutionKind::UserTurn && record.message_ids.contains(&message.id)
            })
            .or(latest);
        let outcome = execution.and_then(|record| record.outcome);
        let running = matches!(snapshot.run_state, RunState::Running | RunState::Stopping);
        let recovered = matches!(
            retry,
            Some(RuntimeRetry::Recovered | RuntimeRetry::Cancelled)
        ) || matches!(
            outcome,
            Some(TurnOutcome::Completed | TurnOutcome::Cancelled)
        ) || snapshot.run_state == RunState::Elsewhere
            || (running
                && current
                    .zip(execution)
                    .is_some_and(|(running, failed)| running.id != failed.id));
        // Pi's retry marker is reused across executions. Scope it to the native
        // execution that produced it, while keeping the transcript anchor intact.
        let identity = if message.id == "pi-auto-retry" {
            execution.map(|record| format!("{}:{}", record.id, message.id))
        } else {
            None
        };
        return Some(Candidate {
            notice: FailureNotice {
                id: failure_id(&conversation.id, identity.as_deref().unwrap_or(&message.id)),
                message_id: Some(message.id.clone()),
                failure,
                detail: Some(detail.clone()),
                retry: retry.clone(),
                active,
            },
            occurred_at: message.timestamp_unix_ms,
            recovered,
            pending: running && !active && outcome != Some(TurnOutcome::Failed),
            execution_id: execution.map(|record| record.id.clone()),
        });
    }
    if snapshot.run_state != RunState::Failed && outcome != Some(TurnOutcome::Failed) {
        return None;
    }
    let latest = latest?;
    Some(Candidate {
        notice: FailureNotice {
            id: failure_id(&conversation.id, &latest.id),
            message_id: None,
            failure: RuntimeFailureKind::Other,
            detail: None,
            retry: None,
            active: false,
        },
        occurred_at: conversation.updated_at_unix_ms,
        execution_id: Some(latest.id.clone()),
        pending: false,
        recovered: matches!(
            snapshot.run_state,
            RunState::Running | RunState::Stopping | RunState::Elsewhere
        ),
    })
}

impl CoreRuntime {
    pub(super) fn project_failure_notice(
        &self,
        snapshot: &ConversationSnapshot,
        source: &'static str,
    ) -> Option<FailureNotice> {
        let summary = &snapshot.conversation;
        let scan = self.scan_candidate(snapshot);
        let transcript = transcript_candidate(snapshot);
        let candidate = match (transcript, scan) {
            (Some(mut candidate), Some(scan)) => {
                if candidate.notice.failure == RuntimeFailureKind::Other
                    && scan.notice.failure != RuntimeFailureKind::Other
                {
                    candidate.notice.failure = scan.notice.failure;
                }
                let missing_detail = candidate.notice.detail.as_deref().is_none_or(|detail| {
                    detail.trim().is_empty() || generic_upstream_detail(detail)
                });
                if missing_detail {
                    candidate.notice.detail = scan.notice.detail;
                }
                Some(candidate)
            }
            (Some(candidate), None) => Some(candidate),
            (None, scan) => scan,
        };
        let Some(mut candidate) = candidate else {
            self.retire_current_failure(summary, source);
            return None;
        };
        if candidate.pending && !candidate.recovered {
            return None;
        }
        let decision = if candidate.recovered {
            Decision::Recovered
        } else if candidate.notice.active {
            Decision::Retrying
        } else {
            Decision::Terminal
        };
        let upstream = self
            .failure_notices
            .borrow()
            .observed
            .get(&summary.id)
            .filter(|previous| previous.id == candidate.notice.id)
            .and_then(|previous| previous.upstream.clone())
            .or_else(|| {
                if self.session.conversation_id() != Some(summary.id.as_str())
                    || !snapshot.executions.current.as_ref().is_some_and(|current| {
                        candidate.execution_id.as_ref() == Some(&current.execution_id)
                    })
                {
                    return None;
                }
                let cause = self.session.gateway()?.runner().turn_failure()?;
                let class = if cause.kind == RuntimeFailureKind::Unauthorized {
                    crate::FailureClass::NeedsAuth
                } else {
                    crate::FailureClass::Unavailable
                };
                let mut failure = crate::Failure::new(class, "上游请求失败")
                    .with_code(format!("upstream_http_{}", cause.status));
                failure.phase = "gateway".into();
                failure.external_message = Some(cause.detail());
                Some((cause.kind, failure))
            });
        if let Some((kind, failure)) = &upstream {
            candidate.notice.failure = *kind;
            candidate.notice.detail = failure.external_message.clone();
        }
        let observation = Observation {
            id: candidate.notice.id.clone(),
            occurred_at: candidate.occurred_at,
            execution_id: candidate.execution_id,
            decision,
            upstream,
        };
        self.observe_failure(summary, observation, source)
            .visible()
            .then_some(candidate.notice)
    }

    fn retire_current_failure(&self, summary: &ConversationSummary, trigger: &'static str) {
        let mut lifecycle = self.failure_notices.borrow_mut();
        if let Some(mut old) = lifecycle.observed.remove(&summary.id) {
            if old.decision.visible() {
                old.decision = Decision::Recovered;
                self.failure_transition(&summary.id, &summary.runtime_id, &old, trigger);
                self.signal_owner(OwnerEvent::Sessions);
            }
            lifecycle.retired.insert(old.id);
        }
    }

    fn native_failure_observation(
        &self,
        summary: &ConversationSummary,
        failure: &NativeFailureActivity,
    ) -> Observation {
        let segment = self
            .conversation_links
            .iter()
            .find(|link| link.id == summary.id)
            .and_then(|link| link.segments.len().checked_sub(1).zip(link.segments.last()));
        let active_id = segment.map_or(summary.id.as_str(), |(_, segment)| {
            segment.native_conversation_id.as_str()
        });
        let message_id =
            segment.map(|(index, _)| continuation::display_id(index, &failure.event_id));
        let decision = if self.runs_elsewhere(active_id) {
            Decision::Recovered
        } else {
            Decision::Terminal
        };
        Observation {
            id: failure_id(
                &summary.id,
                message_id.as_deref().unwrap_or(&failure.event_id),
            ),
            occurred_at: failure.occurred_at_unix_ms,
            execution_id: None,
            decision,
            upstream: None,
        }
    }

    fn scan_failure_evidence(
        &self,
        summary: &ConversationSummary,
    ) -> Option<(String, velune_agent_runtime::activity::LastTurnFailure)> {
        let scan = self.turn_failure_scan(&summary.id).flatten()?;
        scan.failed.then(|| {
            let material = scan.event_key.clone().unwrap_or_else(|| {
                format!("updated:{}", summary.updated_at_unix_ms.unwrap_or_default())
            });
            (material, scan)
        })
    }

    fn scan_failure_material(&self, summary: &ConversationSummary) -> Option<String> {
        self.scan_failure_evidence(summary)
            .map(|(material, _)| material)
    }

    fn scan_failure_id(&self, summary: &ConversationSummary) -> Option<String> {
        let material = self.scan_failure_material(summary)?;
        Some(failure_id(&summary.id, &format!("tail-scan:{material}")))
    }

    fn scan_candidate(&self, snapshot: &ConversationSnapshot) -> Option<Candidate> {
        let summary = &snapshot.conversation;
        let (material, scan) = self.scan_failure_evidence(summary)?;
        Some(Candidate {
            notice: FailureNotice {
                id: failure_id(&summary.id, &format!("tail-scan:{material}")),
                message_id: None,
                failure: scan.failure.unwrap_or(RuntimeFailureKind::Other),
                detail: scan.detail,
                retry: None,
                active: false,
            },
            occurred_at: scan.occurred_unix_ms.or(summary.updated_at_unix_ms),
            recovered: matches!(
                snapshot.run_state,
                RunState::Running | RunState::Stopping | RunState::Elsewhere
            ),
            pending: false,
            execution_id: None,
        })
    }

    fn scan_failure_current(&self, summary: &ConversationSummary) -> Option<bool> {
        let scan = self.turn_failure_scan(&summary.id)??;
        if !scan.failed {
            return Some(false);
        }
        let id = self.scan_failure_id(summary)?;
        Some(!self.failure_dismissed(&summary.id, &id))
    }

    fn observe_failure(
        &self,
        summary: &ConversationSummary,
        mut next: Observation,
        trigger: &'static str,
    ) -> Decision {
        let mut lifecycle = self.failure_notices.borrow_mut();
        if self.failure_dismissed(&summary.id, &next.id) {
            next.decision = Decision::Dismissed;
        }
        if lifecycle.retired.contains(&next.id) {
            return Decision::Recovered;
        }
        if let Some(prior) = lifecycle.observed.get(&summary.id).cloned() {
            if prior.id != next.id {
                if prior
                    .occurred_at
                    .zip(next.occurred_at)
                    .is_some_and(|(old, new)| old > new)
                {
                    return Decision::Recovered;
                }
                lifecycle.retired.insert(prior.id.clone());
                if prior.decision.visible() {
                    self.failure_transition(
                        &summary.id,
                        &summary.runtime_id,
                        &Observation {
                            decision: Decision::Recovered,
                            ..prior
                        },
                        "new_failure",
                    );
                }
            } else {
                if trigger == "native_summary" && next.decision == Decision::Terminal {
                    return prior.decision;
                }
                next.execution_id = next.execution_id.or(prior.execution_id.clone());
                next.occurred_at = next.occurred_at.or(prior.occurred_at);
                next.upstream = next.upstream.or(prior.upstream.clone());
                if next == prior {
                    return prior.decision;
                }
            }
        }
        self.failure_transition(&summary.id, &summary.runtime_id, &next, trigger);
        let decision = next.decision;
        if decision == Decision::Recovered {
            lifecycle.retired.insert(next.id);
            lifecycle.observed.remove(&summary.id);
        } else {
            lifecycle.observed.insert(summary.id.clone(), next);
        }
        self.signal_owner(OwnerEvent::Sessions);
        decision
    }

    /// The conversation carries failure evidence that might still hold it in
    /// the attention group: a native summary failure or a live observation.
    pub(super) fn failure_declared(&self, summary: &ConversationSummary) -> bool {
        summary
            .native_activity
            .as_ref()
            .is_some_and(|activity| activity.failure.is_some())
            || self
                .failure_notices
                .borrow()
                .observed
                .contains_key(&summary.id)
    }

    /// A current, terminal, not-dismissed failure that pre-upgrade reads did
    /// not already settle. Merely opening the conversation never clears this.
    pub(super) fn failure_unhandled(&self, summary: &ConversationSummary) -> bool {
        self.listed_failure_is_current(summary) == Some(true) && !self.failure_pre_read(summary)
    }

    /// Failures that predate activation of the attention model count as
    /// handled, otherwise upgrading would flood the attention group.
    pub(super) fn failure_pre_read(&self, summary: &ConversationSummary) -> bool {
        let occurred = summary
            .native_activity
            .as_ref()
            .and_then(|activity| activity.failure.as_ref())
            .and_then(|failure| failure.occurred_at_unix_ms)
            .or_else(|| {
                let scan = self.turn_failure_scan(&summary.id).flatten()?;
                scan.failed.then_some(scan.occurred_unix_ms).flatten()
            });
        let Some(occurred) = occurred else {
            return false;
        };
        occurred
            <= self
                .organization
                .attention_baseline_unix_ms
                .unwrap_or(self.organization.read_baseline_unix_ms)
                .max(self.organization.read_baseline_unix_ms)
    }

    /// The failure id worth recording as dismissed, if any is current. Native
    /// evidence has a stable event identity even before it was observed live;
    /// tail-only evidence is tied to the transcript revision it was read from.
    pub(super) fn current_failure_id(&self, summary: &ConversationSummary) -> Option<String> {
        if self.listed_failure_is_current(summary) != Some(true) {
            return None;
        }
        if let Some(failure) = summary
            .native_activity
            .as_ref()
            .and_then(|activity| activity.failure.as_ref())
        {
            return Some(self.native_failure_observation(summary, failure).id);
        }
        if let Some(state) = self.failure_notices.borrow().observed.get(&summary.id) {
            return Some(state.id.clone());
        }
        self.scan_failure_id(summary)
    }

    pub(super) fn listed_failure_is_current(&self, summary: &ConversationSummary) -> Option<bool> {
        if let Some(activity) = &summary.native_activity {
            let Some(failure) = &activity.failure else {
                let newer_content = self
                    .failure_notices
                    .borrow()
                    .observed
                    .get(&summary.id)
                    .and_then(|state| state.occurred_at)
                    .zip(activity.content_at_unix_ms)
                    .is_some_and(|(failure, content)| content > failure);
                if newer_content {
                    self.retire_current_failure(summary, "native_progress");
                }
                return Some(false);
            };
            let observation = self.native_failure_observation(summary, failure);
            return Some(
                self.observe_failure(summary, observation, "native_summary") == Decision::Terminal,
            );
        }
        if let Some(state) = self.failure_notices.borrow().observed.get(&summary.id) {
            return Some(
                state.decision == Decision::Terminal
                    && !self.failure_dismissed(&summary.id, &state.id),
            );
        }
        self.scan_failure_current(summary)
    }

    pub(super) fn finished_failure_is_current(&self, conversation: &str, id: &str) -> bool {
        !self.failure_dismissed(conversation, id)
            && self
                .failure_notices
                .borrow()
                .observed
                .get(conversation)
                .is_some_and(|state| state.id == id && state.decision == Decision::Terminal)
            && !self.runs_elsewhere(conversation)
    }

    fn failure_transition(
        &self,
        conversation_id: &str,
        runtime_id: &str,
        state: &Observation,
        trigger: &'static str,
    ) {
        let code = state.decision.code();
        let failure = state.upstream.as_ref().map(|(_, failure)| failure);
        let detail = failure.and_then(|failure| failure.external_message.as_deref());
        tracing::info!(target: "velune_application", event = "conversation_failure_lifecycle",
            failure_id = %state.id, %conversation_id, %runtime_id, execution_id = state.execution_id.as_deref(), trigger, reason = code, upstream_reason = detail);
        let Some(telemetry) = &self.telemetry else {
            return;
        };
        let scope = self.options.home_directory.to_string_lossy();
        let description = match state.decision {
            Decision::Terminal => "执行端报告失败，当前提示可见。",
            Decision::Retrying => "执行端报告失败，代理正在重试。",
            Decision::Dismissed => "这次失败的关闭意图已保存。",
            Decision::Recovered => "执行已推进，先前失败已从当前状态撤下。",
        };
        let result = telemetry.record_problem(
            &scope,
            velune_telemetry::DiagnosticProblem {
                id: state.id.clone(),
                occurred_at_unix_ms: state
                    .occurred_at
                    .unwrap_or_else(crate::scheduled_tasks::now),
                source: "执行会话".into(),
                detail: format!(
                    "{description} {} 会话 {conversation_id}，执行端 {runtime_id}。诊断编号：{}",
                    detail.unwrap_or_default(),
                    state.id
                ),
                code: Some(code.into()),
                phase: Some(trigger.into()),
                operation_id: None,
                peer_id: None,
                activity_key: Some(format!("execution:{conversation_id}:{}", state.id)),
                runtime_id: Some(runtime_id.to_owned()),
                logical_conversation_id_sha256: Some(velune_telemetry::diagnostic_id(
                    conversation_id,
                )),
                resolved_at_unix_ms: (!state.decision.visible()).then(crate::scheduled_tasks::now),
                failure_class: failure
                    .map_or(crate::FailureClass::Unavailable, |failure| failure.class()),
                title: None,
                explanation: None,
                recovery: None,
                shutdown_work_ids: Vec::new(),
            },
        );
        if result.is_err() {
            tracing::warn!(target: "velune_application", event = "conversation_failure_journal_unavailable", failure_id = %state.id, reason = code);
        }
    }

    pub(super) fn failure_dismissed(&self, conversation_id: &str, failure_id: &str) -> bool {
        self.marks(conversation_id)
            .is_some_and(|marks| marks.dismissed_failures.contains(failure_id))
    }

    pub(crate) fn dismiss_conversation_failure(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        failure_id: &str,
    ) -> Result<(), RuntimeError> {
        self.conversation_read_address(runtime_id, conversation_id)?;
        if self.failure_dismissed(conversation_id, failure_id) {
            return Ok(());
        }
        let version = self
            .listed_sources()
            .get(conversation_id)
            .and_then(|source| source.summary.content_version.clone())
            .into_iter()
            .chain(
                std::iter::once(&self.session)
                    .chain(&self.parked)
                    .filter_map(|session| session.projected())
                    .filter(|snapshot| snapshot.conversation.id == conversation_id)
                    .filter_map(|snapshot| snapshot.conversation.content_version.clone()),
            )
            .find(|version| self::failure_id(conversation_id, &version.message_id) == failure_id);
        let legacy_at = self
            .failure_notices
            .borrow()
            .observed
            .get(conversation_id)
            .filter(|state| state.id == failure_id)
            .and_then(|state| state.occurred_at);
        let mut next = self.organization.clone();
        let index = next
            .conversations
            .iter()
            .position(|marks| marks.conversation_id == conversation_id);
        let marks = if let Some(index) = index {
            &mut next.conversations[index]
        } else {
            next.conversations.push(crate::config::ConversationMarks {
                conversation_id: conversation_id.to_owned(),
                ..Default::default()
            });
            next.conversations.last_mut().expect("new marks")
        };
        marks.dismissed_failures.insert(failure_id.to_owned());
        marks.advance_seen(version.as_ref(), legacy_at);
        if let Err(error) = self.store_organization(next) {
            tracing::warn!(target: "velune_application", event = "conversation_failure_dismissal",
                %runtime_id, %conversation_id, %failure_id, reason = "persist_failed");
            return Err(error);
        }
        if let Some(state) = self
            .failure_notices
            .borrow_mut()
            .observed
            .get_mut(conversation_id)
            .filter(|state| state.id == failure_id)
        {
            state.decision = Decision::Dismissed;
            self.failure_transition(conversation_id, runtime_id, state, "dismiss_command");
        }
        self.signal_owner(OwnerEvent::Sessions);
        Ok(())
    }
}
