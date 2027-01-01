use super::*;

impl CoreRuntime {
    pub(super) fn confirm_pi_branch(
        &mut self,
        edit: &mut PiEdit,
        ticket: pi::PiTicket,
    ) -> Result<EditProgress, RuntimeError> {
        let Some(result) = self
            .session
            .pi()?
            .take_confirmation(ticket)
            .map_err(|error| RuntimeError::context("编辑回退票据", error))?
        else {
            return Ok(EditProgress::Waiting);
        };
        if let Err(error) = result {
            if self.session.pi()?.take_edit_fallback(ticket) {
                self.start_pi_edit_fallback(edit)?;
                return Ok(EditProgress::Waiting);
            }
            return Err(dependency_error("消息编辑回退未完成；替换未发送", error));
        }
        edit.branched = true;
        let key = self.session.model_record_key.clone();
        edit.phase = Phase::History(
            self.session
                .pi()?
                .begin_edit_history(&edit.runtime.id, key)
                .map_err(|error| RuntimeError::context("同步编辑回退", error))?,
        );
        Ok(EditProgress::Waiting)
    }

    pub(super) fn confirm_pi_prefix(
        &mut self,
        edit: &mut PiEdit,
        ticket: pi::PiTicket,
    ) -> Result<EditProgress, RuntimeError> {
        let Some(result) = self
            .session
            .pi()?
            .take_confirmation(ticket)
            .map_err(|error| RuntimeError::context("编辑历史票据", error))?
        else {
            return Ok(EditProgress::Waiting);
        };
        result.map_err(|error| RuntimeError::context("同步编辑回退", error))?;
        let prefix = edit.prefix.as_ref().expect("validated retained prefix");
        let native = self
            .session
            .projected()
            .ok_or_else(|| RuntimeError::invalid("回退缺少原生历史"))?;
        let messages: Vec<_> = native
            .messages
            .iter()
            .filter(native_edit_message)
            .cloned()
            .collect();
        let matches = if edit.fallback_committed {
            crate::local::continuation::prefix_digest(&messages)
                .ok()
                .as_ref()
                == Some(&prefix.content_digest)
        } else {
            digest(&messages)? == prefix.native_digest
        };
        if messages.len() != prefix.count || !matches {
            return Err(RuntimeError::invalid(
                "回退历史未匹配原生编辑前缀；替换未发送",
            ));
        }
        self.sync_projection()?;
        match &edit.selection {
            Some(crate::ModelSelection::Managed { .. }) => {
                edit.phase = Phase::Model(
                    self.session
                        .pi()?
                        .begin_edit_model(Some("velune"), "auto")
                        .map_err(|error| RuntimeError::context("编辑模型选择", error))?,
                );
            }
            Some(crate::ModelSelection::Native {
                provider_id,
                model_id,
            }) => {
                edit.phase = Phase::Model(
                    self.session
                        .pi()?
                        .begin_edit_model(provider_id.as_deref(), model_id)
                        .map_err(|error| RuntimeError::context("编辑模型选择", error))?,
                );
            }
            None => {
                self.admit_pi_edit_prompt(edit)?;
            }
        }
        Ok(EditProgress::Waiting)
    }

    pub(super) fn confirm_pi_model(
        &mut self,
        edit: &mut PiEdit,
        ticket: pi::PiTicket,
    ) -> Result<EditProgress, RuntimeError> {
        let Some(result) = self
            .session
            .pi()?
            .take_confirmation(ticket)
            .map_err(|error| RuntimeError::context("编辑模型票据", error))?
        else {
            return Ok(EditProgress::Waiting);
        };
        result.map_err(|error| RuntimeError::context("编辑模型选择", error))?;
        self.admit_pi_edit_prompt(edit)?;
        Ok(EditProgress::Waiting)
    }

    pub(super) fn settle_pi_replacement(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        if let Phase::Prompt(ticket, archive) = &mut edit.phase
            && let Some(result) = self
                .session
                .pi()?
                .take_confirmation(*ticket)
                .map_err(|error| RuntimeError::context("替换输入票据", error))?
        {
            result.map_err(|error| dependency_error("替换输入未确认", error))?;
            let archive = self.apply_accepted_unarchive(archive.take());
            if self.session.pi()?.requires_failure_cleanup() {
                return Self::with_unarchive_result(
                    Err(RuntimeError::after_delivery(
                        "替换输入已被原生接受，但连接已失败；请核对结果，不要重复发送",
                    )),
                    archive,
                );
            }
            return Ok(EditProgress::Complete(archive));
        }
        self.check_pi_edit_install_fence(edit)?;
        Ok(EditProgress::Waiting)
    }

    fn admit_pi_edit_prompt(&mut self, edit: &mut PiEdit) -> Result<(), RuntimeError> {
        self.refresh_transcript();
        let archive = self.capture_archive_basis();
        let input = edit.input.as_mut().expect("validated input retained");
        self.request_turn_settings(&edit.runtime.id, input);
        self.begin_turn_observation();
        self.set_turn_analytics_settings(input.effort.clone(), input.permission_mode.clone());
        if let Some(gateway) = self.session.gateway() {
            gateway
                .begin_user_turn()
                .map_err(|error| RuntimeError::context("CLI 新轮准备", error))?;
        }
        let ticket = self
            .session
            .pi()?
            .begin_edit_prompt(input)
            .map_err(|error| RuntimeError::context("替换输入准入", error))?;
        edit.phase = Phase::Prompt(ticket, archive);
        self.session.cancel_requested = false;
        self.follow_started_turn();
        self.started_turn_observation();
        Ok(())
    }
}
