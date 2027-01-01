use super::agent_files::{AgentFiles, NativeAgentFiles};
use super::*;
use velune_agent_runtime::probe::ProbeBudget;
use velune_agent_runtime::probe::ProbeCancellation;

#[derive(Clone, Default)]
pub(crate) struct PreparedMessage {
    pub text: String,
    pub images: Vec<pi::TurnImage>,
    pub cohub_files: Vec<PathBuf>,
}

impl PreparedMessage {
    pub(super) fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub(super) fn require_content(&self) -> Result<(), RuntimeError> {
        if self.text.trim().is_empty() && self.images.is_empty() && self.cohub_files.is_empty() {
            return Err(RuntimeError::invalid("请输入消息正文"));
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct TurnAttachments {
    files: Vec<PathBuf>,
    images: Vec<pi::TurnImage>,
    cohub_files: Vec<PathBuf>,
}

impl TurnAttachments {
    fn compose(self, text: &str) -> PreparedMessage {
        PreparedMessage {
            text: compose_text(text, &self.files),
            images: self.images,
            cohub_files: self.cohub_files,
        }
    }

    fn read(
        paths: &[String],
        kind: RuntimeKind,
        files: &AgentFiles,
        batch: Option<(&NativeAgentFiles, &Path, &ProbeBudget)>,
    ) -> Result<Self, RuntimeError> {
        let via_cohub = matches!(files, AgentFiles::CohubSpace { .. });
        let variant = velune_agent_runtime::version::variant(kind);
        let mut message = Self::default();
        for (index, path) in paths.iter().map(PathBuf::from).enumerate() {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            if !path.is_absolute() {
                return Err(RuntimeError::invalid_message(format!(
                    "附件 {name} 必须是绝对路径"
                )));
            }
            let metadata = std::fs::metadata(&path).map_err(|error| {
                RuntimeError::invalid_message(format!("无法读取附件 {name}：{error}"))
            })?;
            if !metadata.is_file() {
                return Err(RuntimeError::invalid_message(format!(
                    "附件 {name} 不是文件"
                )));
            }
            if let Some(issue) =
                velune_application_api::composer_attachment_size_issue(metadata.len())
            {
                return Err(RuntimeError::invalid_message(format!("{name}：{issue}")));
            }
            if let Some(image) = pi::ImageType::from_path(&path) {
                if !variant.accepts_images {
                    return Err(RuntimeError::invalid_message(format!(
                        "{} 不接受图片",
                        variant.name
                    )));
                }
                let mut image = pi::TurnImage::read(&path, image)
                    .map_err(|error| RuntimeError::invalid_message(error))?;
                if let Some((files, directory, budget)) = batch {
                    image.path =
                        files.write_attachment(directory, index, &name, image.bytes(), budget)?;
                }
                message.images.push(image);
            } else {
                if let Some((files, directory, budget)) = batch {
                    let bytes = crate::commands::read_content(&path)?;
                    let path = files.write_attachment(directory, index, &name, &bytes, budget)?;
                    if via_cohub {
                        message.cohub_files.push(path);
                    } else {
                        message.files.push(path);
                    }
                } else {
                    std::fs::File::open(&path).map_err(|error| {
                        RuntimeError::invalid_message(format!("无法读取附件 {name}：{error}"))
                    })?;
                    if via_cohub {
                        message.cohub_files.push(path);
                    } else {
                        message.files.push(path);
                    }
                }
            }
        }
        Ok(message)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct AttachmentKey {
    location: super::agent_files::FileOrigin,
    conversation: String,
    kind: RuntimeKind,
    paths: Vec<String>,
}

pub(crate) struct AttachmentWork {
    key: AttachmentKey,
    files: AgentFiles,
    fork_owner: Option<String>,
    cancellation: Option<ProbeCancellation>,
}

#[derive(Clone)]
pub(crate) struct StagedAttachments {
    key: AttachmentKey,
    inputs: Arc<TurnAttachments>,
    fork_owner: Option<String>,
}

impl AttachmentWork {
    fn new(
        files: AgentFiles,
        kind: RuntimeKind,
        conversation: &str,
        paths: &[String],
    ) -> Option<Self> {
        if paths.is_empty() || files.remote_attachment_target().is_none() {
            return None;
        }
        Some(Self {
            key: AttachmentKey {
                location: files.origin(),
                conversation: conversation.into(),
                kind,
                paths: paths.to_owned(),
            },
            files,
            fork_owner: None,
            cancellation: None,
        })
    }

    pub(crate) fn run(
        self,
        admitted: Result<(), crate::Failure>,
    ) -> Result<StagedAttachments, crate::Failure> {
        admitted?;
        let inputs = Arc::new(self.stage().map_err(crate::Failure::from)?);
        Ok(StagedAttachments {
            key: self.key,
            inputs,
            fork_owner: self.fork_owner,
        })
    }

    pub(crate) fn with_cancellation(mut self, flag: Option<ProbeCancellation>) -> Self {
        self.cancellation = flag;
        self
    }

    fn stage(&self) -> Result<TurnAttachments, RuntimeError> {
        CoreRuntime::verify_submission_cancellation(self.cancellation.as_ref())?;
        let timeout = std::time::Duration::from_secs(25);
        let budget = match &self.cancellation {
            Some(flag) => ProbeBudget::with_cancellation(timeout, flag.clone()),
            None => ProbeBudget::new(timeout),
        };
        let files = self
            .files
            .remote_attachment_target()
            .expect("remote attachment target");
        let batch = files.prepare_attachment_batch(
            self.fork_owner.as_deref().unwrap_or(&self.key.conversation),
            &budget,
        )?;
        let result = TurnAttachments::read(
            &self.key.paths,
            self.key.kind,
            &self.files,
            Some((files, &batch, &budget)),
        );
        if result.is_err() {
            let _ = files.remove_attachment_batch(&batch);
        }
        result
    }
}

impl StagedAttachments {
    fn verify(&self, work: Option<&AttachmentWork>) -> Result<(), RuntimeError> {
        if work.is_some_and(|work| self.key == work.key) {
            Ok(())
        } else {
            Err(RuntimeError::from(crate::Failure::new(
                crate::FailureClass::Stale,
                "附件准备期间代理文件位置或附件已改变，请重试",
            )))
        }
    }
}

impl CoreRuntime {
    pub(super) fn prepare_turn_message(
        &self,
        runtime: &RuntimeInstance,
        text: &str,
        paths: &[String],
    ) -> Result<PreparedMessage, RuntimeError> {
        if paths.is_empty() {
            return Ok(PreparedMessage::text(compose_text(text, &[])));
        }
        let files = self.agent_files_for_runtime(runtime)?;
        Ok(TurnAttachments::read(paths, runtime.type_id, &files, None)?.compose(text))
    }

    pub(crate) fn capture_selected_attachment_work(
        &self,
        runtime_id: &str,
        conversation: &str,
        paths: &[String],
    ) -> Result<Option<AttachmentWork>, RuntimeError> {
        if paths.is_empty() {
            return Ok(None);
        }
        let (configuration, _) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        let runtime = configuration.instance();
        Ok(AttachmentWork::new(
            self.agent_files_for_runtime(runtime)?,
            runtime.type_id,
            conversation,
            paths,
        ))
    }

    pub(crate) fn capture_command_attachment_work(
        &self,
        command: &crate::Command,
        paths: &[String],
    ) -> Result<Option<AttachmentWork>, RuntimeError> {
        use crate::Command;
        if let Command::EditSendQueue {
            runtime_id,
            conversation_id,
            operation:
                crate::SendQueueOperation::Steer {
                    id,
                    expected_revision,
                },
            ..
        } = command
        {
            self.conversation_read_address(runtime_id, conversation_id)?;
            return self.capture_queued_steer_attachment_work(
                conversation_id,
                id,
                *expected_revision,
            );
        }
        if paths.is_empty() {
            return Ok(None);
        }
        match command {
            Command::SendTurn {
                target_runtime_id,
                conversation_id,
                ..
            }
            | Command::SendPreparedHandoff {
                target_runtime_id,
                conversation_id,
                ..
            } => self.capture_selected_attachment_work(target_runtime_id, conversation_id, paths),
            Command::SendCurrentTurn {
                conversation_id, ..
            } => {
                let session = self.attachment_session(conversation_id)?;
                let runtime_id = &session
                    .projected()
                    .ok_or_else(|| RuntimeError::invalid("会话执行尚未准备"))?
                    .conversation
                    .runtime_id;
                self.capture_selected_attachment_work(runtime_id, conversation_id, paths)
            }
            Command::SteerTurn {
                runtime_id,
                conversation_id,
                ..
            } => {
                self.conversation_read_address(runtime_id, conversation_id)?;
                let session = self.attachment_session(conversation_id)?;
                self.capture_active_attachment_work(session, conversation_id, paths)
            }
            Command::EditMessage {
                conversation_id,
                target_runtime_id,
                placement,
                ..
            } => {
                let session = self.attachment_session(conversation_id)?;
                let current = session
                    .projected()
                    .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
                let runtime_id = target_runtime_id
                    .as_deref()
                    .unwrap_or(&current.conversation.runtime_id);
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .require_configured()?
                    .instance();
                let files = self.edit_attachment_files(session, runtime, *placement)?;
                let mut work = AttachmentWork::new(files, runtime.type_id, conversation_id, paths);
                if *placement != crate::conversation::EditPlacement::InPlace
                    && let Some(work) = work.as_mut()
                {
                    work.fork_owner = Some(format!("fork:{}", crate::new_record_key()));
                }
                Ok(work)
            }
            Command::EditSendQueue {
                runtime_id,
                conversation_id,
                operation:
                    crate::SendQueueOperation::Add {
                        target_runtime_id, ..
                    },
                ..
            } => {
                self.conversation_read_address(runtime_id, conversation_id)?;
                let session = self.attachment_session(conversation_id)?;
                if self.cohub_queue_route(session, target_runtime_id)? {
                    self.capture_active_attachment_work(session, conversation_id, paths)
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    pub(super) fn attachment_session(
        &self,
        conversation: &str,
    ) -> Result<&session::Session, RuntimeError> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.presents(conversation))
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))
    }

    pub(super) fn capture_active_attachment_work(
        &self,
        session: &session::Session,
        conversation: &str,
        paths: &[String],
    ) -> Result<Option<AttachmentWork>, RuntimeError> {
        if paths.is_empty() {
            return Ok(None);
        }
        Ok(AttachmentWork::new(
            self.agent_files_for_session(session)?,
            self.session_instance(session)?.type_id,
            conversation,
            paths,
        ))
    }

    pub(super) fn edit_attachment_files(
        &self,
        session: &session::Session,
        runtime: &RuntimeInstance,
        placement: crate::conversation::EditPlacement,
    ) -> Result<AgentFiles, RuntimeError> {
        if placement == crate::conversation::EditPlacement::InPlace
            && runtime.type_id == RuntimeKind::Pi
            && self
                .session_instance(session)
                .is_ok_and(|active| active.id == runtime.id)
        {
            return self.agent_files_for_session(session);
        }
        self.agent_files_for_runtime(runtime)
    }

    pub(super) fn deliver_turn_message(
        &self,
        runtime: &RuntimeInstance,
        conversation: &str,
        turn: &crate::ComposedTurn,
        staged: Option<&StagedAttachments>,
    ) -> Result<PreparedMessage, RuntimeError> {
        if turn.attachments.is_empty() && staged.is_none() {
            return Ok(PreparedMessage::text(compose_text(&turn.text, &[])));
        }
        self.deliver_attachment_inputs(
            self.agent_files_for_runtime(runtime)?,
            runtime.type_id,
            conversation,
            turn,
            staged,
        )
    }

    pub(super) fn deliver_attachment_inputs(
        &self,
        files: AgentFiles,
        kind: RuntimeKind,
        conversation: &str,
        turn: &crate::ComposedTurn,
        staged: Option<&StagedAttachments>,
    ) -> Result<PreparedMessage, RuntimeError> {
        let message = Self::compose_attachment_inputs(files, kind, conversation, turn, staged)?;
        if let Some(owner) = staged.and_then(|staged| staged.fork_owner.as_deref()) {
            let native = self
                .session
                .projected()
                .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
            self.record_fork_attachment_owner(&native.conversation.id, owner)?;
        }
        Ok(message)
    }

    fn compose_attachment_inputs(
        files: AgentFiles,
        kind: RuntimeKind,
        conversation: &str,
        turn: &crate::ComposedTurn,
        staged: Option<&StagedAttachments>,
    ) -> Result<PreparedMessage, RuntimeError> {
        let work = AttachmentWork::new(files.clone(), kind, conversation, &turn.attachments);
        if let Some(staged) = staged {
            staged.verify(work.as_ref())?;
            return Ok(staged.inputs.as_ref().clone().compose(&turn.text));
        }
        if work.is_some() {
            return Err(RuntimeError::from(crate::Failure::new(
                crate::FailureClass::Stale,
                "远端附件尚未准备，请重试",
            )));
        }
        Ok(TurnAttachments::read(&turn.attachments, kind, &files, None)?.compose(&turn.text))
    }

    pub(super) fn capture_pi_edit_message(
        &self,
        runtime: &RuntimeInstance,
        conversation: &str,
        turn: crate::ComposedTurn,
        staged: Option<&StagedAttachments>,
    ) -> Result<impl FnOnce() -> Result<PreparedMessage, RuntimeError> + Send + use<>, RuntimeError>
    {
        let files = self.edit_attachment_files(
            &self.session,
            runtime,
            crate::conversation::EditPlacement::InPlace,
        )?;
        let staged = staged.cloned();
        let kind = runtime.type_id;
        let conversation = conversation.to_owned();
        Ok(move || {
            Self::compose_attachment_inputs(files, kind, &conversation, &turn, staged.as_ref())
        })
    }

    pub(super) fn verify_fork_attachments(
        &self,
        runtime: &RuntimeInstance,
        conversation: &str,
        turn: &crate::ComposedTurn,
        staged: Option<&StagedAttachments>,
    ) -> Result<(), RuntimeError> {
        if let Some(staged) = staged {
            let work = AttachmentWork::new(
                self.agent_files_for_runtime(runtime)?,
                runtime.type_id,
                conversation,
                &turn.attachments,
            );
            return staged.verify(work.as_ref());
        }
        if self
            .capture_selected_attachment_work(&runtime.id, conversation, &turn.attachments)?
            .is_some()
        {
            return Err(RuntimeError::invalid("远端附件尚未准备，请重试"));
        }
        self.prepare_turn_message(runtime, &turn.text, &turn.attachments)?
            .require_content()
    }

    pub(super) fn send_fork_with_attachments(
        &mut self,
        request: super::conversations::TurnRequest,
        options: super::model_selection::TurnOptions,
        mut staged: Option<StagedAttachments>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        if let Some(staged) = &mut staged {
            staged.key.conversation = request.conversation_id.clone();
        }
        self.send_edited_fork_turn(request, options, staged.as_ref())
    }

    pub(super) fn prepare_active_turn_message(
        &self,
        turn: &crate::ComposedTurn,
        staged: Option<&StagedAttachments>,
    ) -> Result<PreparedMessage, RuntimeError> {
        if turn.attachments.is_empty() && staged.is_none() {
            return Ok(PreparedMessage::text(compose_text(&turn.text, &[])));
        }
        let id = self
            .session
            .conversation_id()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.deliver_attachment_inputs(
            self.active_agent_files()?,
            self.active_instance()?.type_id,
            id,
            turn,
            staged,
        )
    }
}

pub(super) fn compose_text(text: &str, files: &[PathBuf]) -> String {
    let paths = files.iter().map(|path| path.to_string_lossy());
    velune_conversation::attachment_list::compose(
        text,
        paths.collect::<Vec<_>>().iter().map(|path| path.as_ref()),
    )
}
