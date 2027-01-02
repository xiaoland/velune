use super::*;
use crate::local::{attachments::compose_text, conversations::TurnRequest};
use sha2::{Digest, Sha256};
use velune_agent_runtime::{TurnImage, TurnInput, probe::ProbeBudget};

impl CoreRuntime {
    /// Returns no result when the conversation has no confirmed external queue.
    pub(in crate::local) fn submit_to_external_queue(
        &mut self,
        request: &TurnRequest,
    ) -> Result<Option<crate::SnapshotResult>, RuntimeError> {
        let Some(head) = self.submission_context() else {
            return Ok(None);
        };
        if head.input_access != InputAccess::ExternalQueue {
            if head.conversation.id == request.conversation_id
                && self.addresses_source(&request.source_runtime_id, &request.conversation_id)
                && let Some(submission) = request.submission_id.as_deref()
                && let Ok(Some(target)) = self.control_target()
                && matches!(
                    target.probe,
                    velune_agent_runtime::control::Probe::CodexQueue
                )
                && let Some(queue_id) =
                    velune_agent_runtime::native::previous_external_submission(&target, submission)
                        .map_err(external_delivery_error)?
            {
                return self
                    .accepted_submission_result(crate::SubmissionReceipt::Queued { queue_id })
                    .map(Some);
            }
            return Ok(None);
        }
        self.check_head_handoff(&head)?;
        Self::submission_admission(&self.session, &head)
            .accept_queue
            .map_err(RuntimeError::invalid)?;
        self.check_submission_cancelled(&request.conversation_id)?;
        if head.conversation.id != request.conversation_id
            || !self.addresses_source(&request.source_runtime_id, &request.conversation_id)
        {
            return Err(RuntimeError::invalid("会话来源已变化，请刷新后重试"));
        }
        let runtime = self
            .resolve_runtime_address(&request.runtime_id)
            .configured_instance()?;
        if runtime.id != head.context_runtime_id {
            return Err(RuntimeError::invalid("持有方队列只能沿用当前代理"));
        }
        if !self.runtime_execution_enabled(runtime) {
            return Err(RuntimeError::invalid("会话运行时不可用"));
        }
        let target = self
            .control_target()?
            .ok_or_else(|| RuntimeError::invalid("无法定位持有方队列"))?;
        let (owner, _) = self
            .control_observations
            .external_queue(&target)
            .ok_or_else(|| RuntimeError::invalid("持有方队列已变化，请刷新后重试"))?;
        let submission = request
            .submission_id
            .clone()
            .unwrap_or_else(crate::new_record_key);
        let input = external_input(&target, &submission, &request.turn)?;
        self.check_submission_cancelled(&request.conversation_id)?;
        let receipt = self
            .control_observations
            .submit_external_queue(&target, &owner, &submission, &input)
            .map_err(external_delivery_error)?;
        let queue_id = receipt.queue_id;
        self.control_observations
            .record_external_queue(&target, owner, receipt.pending);
        self.accepted_submission_result(crate::SubmissionReceipt::Queued { queue_id })
            .map(Some)
    }
}

fn external_input(
    target: &Target,
    submission: &str,
    turn: &crate::ComposedTurn,
) -> Result<TurnInput, RuntimeError> {
    let mut files = Vec::new();
    let mut images = Vec::new();
    let budget = ProbeBudget::new(std::time::Duration::from_secs(25));
    // The receiver may execute arbitrarily late. Keep receiver-owned paths out of
    // the composer's upload and remote attachment batches, which are pruned.
    let key = format!("{:x}", Sha256::digest(submission.as_bytes()));
    let root = target
        .execution
        .join_path(&target.agent_dir, "velune-external-queue-files".as_ref());
    let batch = target.execution.join_path(&root, key.as_ref());
    for (index, attachment) in turn.attachments.iter().enumerate() {
        let path = Path::new(attachment);
        let name = path
            .file_name()
            .ok_or_else(|| RuntimeError::invalid("附件路径不可用"))?;
        if !path.is_absolute() {
            return Err(RuntimeError::invalid("持有方队列需要可读取的绝对附件路径"));
        }
        if !std::fs::metadata(path)
            .map_err(|error| RuntimeError::context("读取持有方附件", error))?
            .is_file()
        {
            return Err(RuntimeError::invalid("持有方队列仅支持普通文件和图片"));
        }
        let image = velune_agent_runtime::ImageType::from_path(path)
            .map(|kind| TurnImage::read(path, kind))
            .transpose()
            .map_err(RuntimeError::invalid_message)?;
        let file_data;
        let data = if let Some(image) = &image {
            image.bytes()
        } else {
            file_data = crate::commands::read_content(path)?;
            &file_data
        };
        let digest = format!("{index}-{:x}", Sha256::digest(data));
        let directory = target.execution.join_path(&batch, digest.as_ref());
        let destination = target.execution.join_path(&directory, Path::new(name));
        target
            .execution
            .create_dir_all_with_budget(&directory, &budget)
            .map_err(|error| RuntimeError::context("准备持有方附件目录", error))?;
        target
            .execution
            .write_file_atomic_with_budget(&destination, data, &budget)
            .map_err(|error| RuntimeError::context("保存持有方附件", error))?;
        if let Some(mut image) = image {
            image.path = destination;
            images.push(image);
        } else {
            files.push(destination);
        }
    }
    let text = compose_text(&turn.text, &files);
    if text.trim().is_empty() && images.is_empty() {
        return Err(RuntimeError::invalid("请输入消息正文"));
    }
    Ok(TurnInput {
        text,
        images,
        effort: None,
        permission_mode: None,
    })
}

fn external_delivery_error(error: velune_agent_runtime::native::Error) -> RuntimeError {
    if error.code() == "delivery_unknown" {
        RuntimeError::from(
            crate::Failure::new(crate::FailureClass::OutcomeUnknown, error.to_string())
                .with_code(error.code()),
        )
    } else {
        RuntimeError::invalid_message(format!("持有方队列发送失败：{error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_queue_retains_files_after_source_cleanup_and_ignores_settings() {
        let root = velune_test_support::TempRoot::new("external-queue-files");
        let source = root.join("source.txt");
        std::fs::write(&source, "attachment").unwrap();
        let target = Target {
            execution: velune_agent_runtime::execution::ExecutionTarget::Local,
            os_home: None,
            agent_dir: root.to_path_buf(),
            native_id: "a".into(),
            probe: velune_agent_runtime::control::Probe::CodexQueue,
        };
        let turn = crate::ComposedTurn {
            text: "question".into(),
            effort: Some("high".into()),
            permission_mode: Some("full".into()),
            attachments: vec![source.to_string_lossy().into_owned()],
            ignore_daily_limit: false,
        };
        let input = external_input(&target, "submit-1", &turn).unwrap();
        let retry = external_input(&target, "submit-1", &turn).unwrap();
        assert_eq!(input.text, retry.text);
        assert!(input.effort.is_none() && input.permission_mode.is_none());
        std::fs::remove_file(&source).unwrap();
        let key = format!("{:x}", Sha256::digest(b"submit-1"));
        let digest = format!("0-{:x}", Sha256::digest(b"attachment"));
        let retained = root
            .join("velune-external-queue-files")
            .join(key)
            .join(digest)
            .join("source.txt");
        assert_eq!(std::fs::read_to_string(&retained).unwrap(), "attachment");
        assert!(input.text.contains(retained.to_str().unwrap()));
    }
}
