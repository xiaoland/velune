use super::*;

impl CoreRuntime {
    pub(super) fn prepare_pi_deletion(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        if matches!(self.session.active_state, ActiveState::Pending(_)) {
            return Ok(EditProgress::Waiting);
        }
        if self.session.active_state.live().is_some() {
            let _ = self.start_native_cleanup_worker();
            return Ok(EditProgress::Waiting);
        }
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let reads = self.capture_pi_edit_sources(&current)?;
        let runtime_id = edit.runtime.id.clone();
        let reference = edit.native_id.clone();
        let config = self.pi_history_configuration(&edit.runtime)?;
        edit.phase = Phase::Io(self.pi_edit_io(edit.application, move |_| {
            use sha2::{Digest, Sha256};
            let location =
                pi_location::PiLocation::resolve_reference(&config, &runtime_id, &reference)?;
            let path = location.path();
            let before = fs::read(path)?;
            let loaded = reads.load()?;
            if fs::read(path)? != before {
                return Err(RuntimeError::invalid("Pi 删除来源读取期间已改变"));
            }
            Ok(PiEditIoValue::DeleteSources(
                loaded,
                format!("{:x}", Sha256::digest(before)),
            ))
        })?);
        Ok(EditProgress::Waiting)
    }

    pub(super) fn delete_pi_source(
        &mut self,
        edit: &mut PiEdit,
        loaded: Vec<browsing::LoadedHistory>,
        expected_digest: String,
    ) -> Result<EditProgress, RuntimeError> {
        let sources = self.finish_pi_sources(loaded)?;
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        self.check_pi_edit_sources(&current, edit.link.as_ref(), &sources)?;
        if sources.last().is_none_or(|source| {
            !edit.source_matches(&source.messages, &source.message_identity_confirmations)
        }) {
            return Err(RuntimeError::invalid("Pi 删除来源已改变"));
        }
        self.require_input_access()?;
        self.backup_edit_links()?;
        let config = self.pi_history_configuration(&edit.runtime)?;
        if !matches!(
            config.execution,
            velune_agent_runtime::execution::ExecutionTarget::Local
        ) {
            return Err(RuntimeError::invalid("远程 Pi 暂不支持安全删除消息"));
        }
        let preparation = self.execution_preparation(&edit.runtime)?.1;
        let runtime_id = edit.runtime.id.clone();
        let reference = edit.native_id.clone();
        let id = edit.message_id.clone();
        let EditAction::Delete { truncate } = edit.action else {
            return Err(RuntimeError::invalid("Pi 编辑操作与删除阶段不匹配"));
        };
        let backup = self.options.home_directory.join("conversation-edits");
        let read = self.prepare_history_read(&edit.runtime.id, &edit.native_id)?;
        edit.phase = Phase::DeleteComplete(self.pi_edit_io(edit.application, move |_| {
            preparation.prepare()?;
            let location =
                pi_location::PiLocation::resolve_reference(&config, &runtime_id, &reference)?;
            velune_agent_runtime::history::delete_pi_message(
                &config,
                location.path(),
                &id,
                truncate,
                &expected_digest,
                &backup,
            )
            .map_err(|error| RuntimeError::context("删除 Pi 消息", error))?;
            Ok(PiEditIoValue::Deleted(read.load().map(Box::new)))
        })?);
        Ok(EditProgress::Waiting)
    }

    pub(super) fn settle_pi_deletion(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        let completion = if let Phase::DeleteComplete(io) = &mut edit.phase {
            io.take()
        } else {
            None
        };
        let harvested = completion.is_some();
        if let Some(result) = completion {
            let (_, PiEditIoValue::Deleted(loaded)) = result.map_err(|error| {
                RuntimeError::operation_indeterminate(format!(
                    "消息删除操作已结束，但修改结果未确认；请核对原生备份，不要重试：{error}"
                ))
            })?
            else {
                unreachable!()
            };
            edit.branched = true;
            edit.phase = Phase::DeleteReady(loaded);
        }
        if edit.delete_install_error.is_none() {
            edit.delete_install_error = self.check_pi_edit_install_fence(edit).err();
        }
        if harvested {
            return Ok(EditProgress::Ready);
        }
        if matches!(edit.phase, Phase::DeleteComplete(_)) {
            return Ok(EditProgress::Waiting);
        }
        if let Some(error) = edit.delete_install_error.take() {
            return Err(error);
        }
        let Phase::DeleteReady(loaded) = std::mem::replace(&mut edit.phase, Phase::Stop) else {
            unreachable!()
        };
        let fresh = self.finish_history_read(*loaded?)?;
        self.session.set_history(fresh);
        Ok(EditProgress::Complete(Ok(())))
    }
}
