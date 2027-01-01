use super::*;
use crate::local::{
    CoreRuntime,
    attachments::{AttachmentWork, StagedAttachments},
};

impl Owner {
    pub(super) fn start_attachment_upload(
        &mut self,
        view: ClientViewId,
        remote: bool,
        name: String,
        bytes: Vec<u8>,
        reply: CommandReply,
    ) {
        self.ensure_view(&view, remote);
        let incarnation = self.views.incarnation(&view).expect("view was inserted");
        let directory = self.application.attachment_directory.clone();
        self.schedule_history_task(Box::new(move |admitted| {
            let uploaded = admitted.and_then(|()| {
                crate::commands::publish_upload(&directory, name, bytes).map_err(Failure::from)
            });
            Box::new(move |owner| {
                let result = uploaded.and_then(|(reference, path)| {
                    if !owner.views.is_current(&view, incarnation) {
                        owner
                            .application
                            .runtime
                            .enqueue_runtime_reap(Box::new(move || {
                                if let Some(upload_dir) = path.parent() {
                                    let _ = std::fs::remove_dir_all(upload_dir);
                                }
                            }));
                        return Err(Failure::invalid("原请求视图已关闭，附件未登记"));
                    }
                    owner.application.install_upload(view, &reference, path);
                    owner.response_for(remote, Response::UploadAttachment(reference))
                });
                let _ = reply.send(result);
            })
        }));
    }

    pub(super) fn stage_turn_files(
        &mut self,
        work: AttachmentWork,
        finish: impl FnOnce(&mut Self, Result<StagedAttachments, Failure>) + Send + 'static,
    ) {
        self.schedule_history_task(Box::new(move |admitted| {
            let staged = work.run(admitted);
            Box::new(move |owner| finish(owner, staged))
        }));
    }

    pub(super) fn schedule_queued_attachment_work(&mut self) {
        for cleanup in self.application.runtime.attachment_cleanup.take() {
            self.schedule_history_task(Box::new(move |admitted| {
                let result = admitted.and_then(|()| cleanup.run().map_err(Failure::from));
                Box::new(move |_| {
                    if let Err(error) = result {
                        tracing::warn!(target: "velune_application", event = "agent_files_delete_cleanup_failed", code = %error.code);
                    }
                })
            }));
        }
        for (id, revision, work) in
            std::mem::take(&mut self.application.runtime.queued_attachment_work)
        {
            self.stage_turn_files(work, move |owner, staged| {
                owner
                    .application
                    .runtime
                    .finish_queued_attachments(&id, revision, staged);
            });
        }
    }

    pub(super) fn plan_command_files(
        &self,
        view: &ClientViewId,
        remote: bool,
        command: &Command,
    ) -> Result<Option<AttachmentWork>, Failure> {
        let mut resolved = command.clone();
        self.application
            .resolve_input_attachments(&mut resolved, view, remote)?;
        let paths = resolved
            .composed_turn_mut()
            .map_or(&[][..], |turn| turn.attachments.as_slice());
        self.application
            .runtime
            .capture_command_attachment_work(command, paths)
            .map_err(Failure::from)
    }

    pub(super) fn with_command_files(
        &mut self,
        view: &ClientViewId,
        context: Option<&ExecutionContext>,
        command: Command,
        cancellation: Option<ProbeCancellation>,
        reply: CommandReply,
        dispatch: impl FnOnce(&mut Self, Command, Option<StagedAttachments>, CommandReply)
        + Send
        + 'static,
    ) {
        let plan = (|| {
            if context.is_some() && command.traits().requires_revision() {
                self.check_revision(context)?;
            }
            CoreRuntime::verify_submission_cancellation(cancellation.as_ref())
                .map_err(Failure::from)?;
            self.plan_command_files(view, context.is_some(), &command)
        })();
        let work = match plan {
            Ok(None) => {
                dispatch(self, command, None, reply);
                return;
            }
            Ok(Some(work)) => work,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let incarnation = self.views.incarnation(view);
        let view = view.clone();
        self.stage_turn_files(
            work.with_cancellation(cancellation.clone()),
            move |owner, staged| {
                let staged = staged.and_then(|staged| {
                    if incarnation.is_none_or(|id| !owner.views.is_current(&view, id)) {
                        return Err(Failure::invalid("原请求视图已关闭，附件未发送"));
                    }
                    CoreRuntime::verify_submission_cancellation(cancellation.as_ref())
                        .map_err(Failure::from)?;
                    Ok(staged)
                });
                match staged {
                    Ok(staged) => dispatch(owner, command, Some(staged), reply),
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            },
        );
    }

    pub(super) fn begin_live_command(
        &mut self,
        execution: execution::LiveExecution,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
        cancellation: Option<ProbeCancellation>,
        reply: CommandReply,
    ) {
        let address = view.clone();
        let admission = context.clone();
        self.with_command_files(
            &address,
            admission.as_ref(),
            command,
            cancellation.clone(),
            reply,
            move |owner, command, files, reply| {
                let staged = execution::StagedLiveCommand {
                    execution,
                    view,
                    context,
                    command,
                    cancellation,
                    reply,
                    files,
                };
                match staged.command {
                    Command::EditMessage { .. } | Command::DeleteUserMessage { .. } => {
                        owner.start_edit_history(staged)
                    }
                    _ => owner.execute_live_command(staged),
                }
            },
        );
    }

    pub(super) fn execute_composed_command(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
        cancellation: Option<(String, ProbeCancellation)>,
        reply: CommandReply,
    ) {
        let address = view.clone();
        let admission = context.clone();
        self.with_command_files(
            &address,
            admission.as_ref(),
            command,
            cancellation.as_ref().map(|(_, flag)| flag.clone()),
            reply,
            move |owner, command, files, reply| {
                owner.application.runtime.submission_cancellation = cancellation;
                let result = owner.execute_with_files(view, context, command, files);
                owner.application.runtime.submission_cancellation = None;
                let _ = reply.send(result);
            },
        );
    }
}
