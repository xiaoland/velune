use super::*;
use crate::local::{
    runtime_execution::ExecutionPreparation,
    runtime_source::{Reader, RuntimeSourceKey},
};

#[derive(Clone)]
pub(crate) struct PinWrite {
    pub(super) source: RuntimeSourceKey,
    preparation: ExecutionPreparation,
    id: String,
    pinned: bool,
}

impl PinWrite {
    pub(crate) fn run(&self) -> Result<OrganizationEvidence, RuntimeError> {
        let prepared = self.preparation.prepare()?;
        let reader = self
            .source
            .reader()
            .with_prepared_resources(prepared.as_ref());
        let Reader::Native(config) = reader.as_ref() else {
            unreachable!("only native history readers own pins")
        };
        let changed = match config.kind {
            RuntimeKind::Codex166 => {
                velune_agent_runtime::native::codex_projects::set_pin(config, &self.id, self.pinned)
                    .map_err(|error| {
                        RuntimeError::runtime_operation("Codex 原生置顶失败", error.into())
                    })?
            }
            _ => history::set_pin(config, &self.id, self.pinned).map_err(|error| {
                use history::HistoryFailureKind;
                if matches!(
                    error.kind(),
                    HistoryFailureKind::BridgeContract
                        | HistoryFailureKind::Transport
                        | HistoryFailureKind::Timeout
                ) {
                    return RuntimeError::operation_indeterminate(
                        "无法确认原生置顶结果，请刷新会话列表",
                    );
                }
                RuntimeError::context(
                    if config.kind == RuntimeKind::DeepSeek {
                        "DeepSeek 置顶失败，请检查 Web 实例的连接与授权"
                    } else {
                        "Claude Code 置顶失败，请检查后台任务是否已变化"
                    },
                    error,
                )
            })?,
        };
        Ok(if changed {
            OrganizationEvidence::NativeApplied
        } else {
            OrganizationEvidence::AlreadySatisfied
        })
    }
}

impl CoreRuntime {
    pub(in crate::local::organization) fn native_pinned(
        &self,
        summary: &ConversationSummary,
    ) -> bool {
        let (runtime, id) = self.native_segment_address(summary);
        self.history_listings
            .borrow()
            .get(runtime)
            .is_some_and(|listing| listing.pins.contains(id))
    }

    pub(super) fn plan_pin(
        &self,
        summary: &ConversationSummary,
        pinned: bool,
    ) -> Result<Option<OrganizationNativeWrite>, RuntimeError> {
        let (owner, id) = self.native_segment_address(summary);
        let runtime = self.resolve_runtime_address(owner).configured_instance()?;
        match runtime.type_id {
            RuntimeKind::Codex166 => (),
            RuntimeKind::ClaudeCode | RuntimeKind::DeepSeek => {
                let Some(listing) = self.cached_history_listing(runtime) else {
                    return Ok(None);
                };
                if !listing.has_native_pin(id) {
                    return Ok(None);
                }
            }
            RuntimeKind::Devin if !pinned && self.native_pinned(summary) => {
                return Err(RuntimeError::unsupported(
                    "请在 Devin 中取消原生置顶，然后刷新会话列表".into(),
                ));
            }
            _ => return Ok(None),
        }
        let source = self.list_source_key(runtime)?;
        let preparation = self.history_preparation(runtime, source.reader())?;
        let id = id
            .strip_prefix(owner)
            .and_then(|id| id.strip_prefix(':'))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RuntimeError::invalid_conversation_id(id, owner))?;
        Ok(Some(OrganizationNativeWrite::Pin(Box::new(PinWrite {
            source,
            preparation,
            id: id.to_owned(),
            pinned,
        }))))
    }

    pub(super) fn finish_pin(
        &self,
        write: &PinWrite,
        evidence: OrganizationEvidence,
    ) -> Result<OrganizationEvidence, RuntimeError> {
        if !write.source.is_current(self) {
            return Err(RuntimeError::invalid("置顶期间运行时已切换，请刷新后重试"));
        }
        let runtime = write.source.runtime_id();
        let id = format!("{runtime}:{}", write.id);
        if let Some(listing) = self.history_listings.borrow_mut().get_mut(runtime) {
            listing.install_pin(&id, write.pinned);
            self.advance_history_index_generation();
        }
        Ok(evidence)
    }
}
