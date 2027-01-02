use super::*;
use velune_application_api::DISPLAYED_ACTIVITY_CONFLICT;

fn read_activity_conflict(message: &str) -> RuntimeError {
    let mut failure = crate::Failure::new(crate::FailureClass::Stale, message);
    failure.code = DISPLAYED_ACTIVITY_CONFLICT.into();
    RuntimeError::from(failure)
}

impl CoreRuntime {
    pub(super) fn log_read_rejection(
        &self,
        references: &[ConversationReference],
        change: &ConversationOrganizationChange,
        error: &RuntimeError,
    ) {
        if !matches!(
            change,
            ConversationOrganizationChange::MarkRead
                | ConversationOrganizationChange::NoteDisplayed { .. }
        ) {
            return;
        }
        let failure = crate::Failure::from(error);
        let listed = self.listed_sources();
        for reference in references {
            let summary = listed
                .get(&reference.conversation_id)
                .map(|source| &source.summary);
            tracing::info!(target: "velune_application", event = "conversation_read_rejected",
                conversation_id = %reference.conversation_id, runtime_id = %reference.runtime_id,
                displayed_version = ?reference.displayed_content_version,
                listed_version = ?summary.and_then(|summary| summary.content_version.as_ref()),
                displayed_native_revision = ?reference.native_read_state.as_ref().map(|state| &state.revision),
                listed_native_revision = ?summary.and_then(|summary| summary.read_state()).map(|state| &state.revision),
                reason = %failure.code);
        }
    }

    pub(super) fn organization_read_plan(
        &self,
        source: &ListedSource,
        reference: &ConversationReference,
        change: &ConversationOrganizationChange,
    ) -> Result<Option<OrganizationNativeWrite>, RuntimeError> {
        let summary = &source.summary;
        let read = matches!(
            change,
            ConversationOrganizationChange::MarkRead
                | ConversationOrganizationChange::NoteDisplayed { .. }
        );
        if summary.read_state().is_none() && reference.native_read_state.is_none() {
            if read
                && reference.displayed_content_version.is_none()
                && reference.displayed_activity_unix_ms.is_none()
            {
                tracing::info!(target: "velune_application", event = "conversation_read_rejected",
                    conversation_id = %summary.id, runtime_id = %summary.runtime_id, change = ?change,
                    displayed_version = ?reference.displayed_content_version, listed_version = ?summary.content_version,
                    reason = "missing_displayed_content");
                return Err(read_activity_conflict(
                    "缺少已展示的活动版本，请更新客户端或刷新会话后重试",
                ));
            }
            return Ok(None);
        }
        let (owner, native) = self.native_segment(summary);
        let expected_id = format!("{owner}:{native}");
        let receipt = reference
            .native_read_state
            .as_ref()
            .filter(|receipt| receipt.conversation_id == expected_id)
            .ok_or_else(|| RuntimeError::invalid("会话已读状态已改变，请刷新后重试"))?;
        let (runtime_id, _) = receipt
            .conversation_id
            .split_once(':')
            .ok_or_else(|| RuntimeError::invalid("原生会话身份无效"))?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?;
        if runtime.type_id != RuntimeKind::Codex166 {
            return Err(RuntimeError::invalid("此运行时没有原生已读状态"));
        }
        if summary.id != receipt.conversation_id && summary.read_state().is_none() {
            self.reach(runtime, &receipt.conversation_id)?
                .ok_or_else(|| RuntimeError::not_found("会话", &receipt.conversation_id))?;
        }
        Ok(Some(OrganizationNativeWrite::Read {
            config: Box::new(self.history_config(runtime)?),
            runtime_id: runtime_id.to_owned(),
            receipt: receipt.clone(),
            read,
        }))
    }
}
