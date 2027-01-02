use super::{CommandReply, Job, command_dispatch::Delivery, owner::Owner};
use crate::{
    ApplicationReply, Command, Error, ExecutionContext, Failure, FailureClass, Response, Revision,
    local::{Focus, Login, reaping::CloseGeneration},
    repository::PresentationDefaults,
};
use std::{collections::VecDeque, sync::mpsc};
use velune_application_api::{ComposerContextKey, ComposerInputOperation};

pub(super) type StorageCompletion = Box<dyn FnOnce(&mut Owner) + Send>;
type StorageWork = Box<dyn FnOnce(Result<(), Error>) -> StorageCompletion + Send>;
type ConfigurationSaved = Box<dyn FnOnce(Result<Revision, Failure>) + Send>;

enum PresentationTarget {
    View {
        delivery: Delivery,
        incarnation: u64,
    },
    Device {
        expected: Revision,
        saved: ConfigurationSaved,
    },
}

struct PreparedPresentation {
    defaults: PresentationDefaults,
    view_defaults: Option<PresentationDefaults>,
    response: Option<Response>,
}

pub(super) struct StorageWorker {
    send: mpsc::Sender<StorageWork>,
    presentation_pending: bool,
    presentation_waiters: VecDeque<(Command, PresentationTarget)>,
    pub(super) composer_pending: bool,
    composer_waiters: VecDeque<StorageCompletion>,
}

impl StorageWorker {
    pub(super) fn start(owner: mpsc::Sender<Job>) -> std::io::Result<Self> {
        let (send, receiver) = mpsc::channel::<StorageWork>();
        std::thread::Builder::new()
            .name("velune-state-storage".into())
            .spawn(move || {
                for work in receiver {
                    let _ = owner.send(Job::StorageFinished(work(Ok(()))));
                }
            })?;
        Ok(Self {
            send,
            presentation_pending: false,
            presentation_waiters: VecDeque::new(),
            composer_pending: false,
            composer_waiters: VecDeque::new(),
        })
    }

    pub(super) fn pending_commits(&self) -> impl Iterator<Item = (String, Option<String>)> {
        [
            (self.presentation_pending, "presentation", "界面偏好"),
            (self.composer_pending, "composer", "会话输入"),
        ]
        .into_iter()
        .filter(|(pending, _, _)| *pending)
        .map(|(_, id, name)| (id.into(), Some(name.into())))
    }
}

pub(super) fn is_presentation(command: &Command) -> bool {
    matches!(
        command,
        Command::SetConversationBrowserPreferences { .. }
            | Command::SetConversationBrowserLimits { .. }
            | Command::SetOutlinePresentation { .. }
            | Command::SetLinkedConversationOpening { .. }
            | Command::SetUsageDisplay { .. }
            | Command::SetContextUsageDisplay { .. }
            | Command::SetStatusLine { .. }
    )
}

pub(super) fn writes_composer(command: &Command) -> bool {
    if super::tracked_submission::tracked_id(command).is_some() {
        return true;
    }
    match command {
        Command::ManageComposerInputs { operation } => {
            !matches!(operation, ComposerInputOperation::Read { .. })
        }
        Command::SetComposerDraft { .. }
        | Command::SetNextTurnIntent { .. }
        | Command::UploadComposerAttachment { .. }
        | Command::DeclareOversizedComposerAttachment { .. }
        | Command::DeleteConversation { .. }
        | Command::EditSendQueue {
            operation: crate::SendQueueOperation::Withdraw { .. },
            ..
        } => true,
        _ => false,
    }
}

impl Owner {
    fn defer_composer_write(&mut self, resume: impl FnOnce(&mut Owner) + Send + 'static) {
        self.storage.composer_waiters.push_back(Box::new(resume));
    }

    pub(super) fn finish_deleted(
        &mut self,
        cursor: CloseGeneration,
        mut result: Result<ApplicationReply, Failure>,
        conversation_id: String,
        reply: CommandReply,
    ) {
        if !matches!(&result, Ok(ApplicationReply { response: Response::DeleteConversation(receipt), .. }) if receipt.complete())
        {
            self.finish_after_reaping(cursor, result, reply);
            return;
        }
        if self.storage.composer_pending {
            self.defer_composer_write(move |owner| {
                owner.finish_deleted(cursor, result, conversation_id, reply)
            });
            return;
        }
        let context = self.application.composer.deleted_context(conversation_id);
        self.storage.composer_pending = true;
        let write = self.application.composer.prepare_forget(context, true);
        self.schedule_storage(write, move |owner, cleanup| {
            match cleanup {
                Ok(next) => owner.application.composer.install_cleanup(next),
                Err(error) => {
                    if let Ok(ApplicationReply {
                        response: Response::DeleteConversation(receipt),
                        ..
                    }) = &mut result
                    {
                        receipt
                            .cleanup_failures
                            .push(crate::conversation_stage_failure("composer_cleanup", error));
                    }
                }
            }
            if let Ok(result) = &mut result {
                result.revision = owner.revision;
            }
            owner.finish_after_reaping(cursor, result, reply);
            owner.finish_composer_write();
        });
    }

    pub(super) fn forget_composer_inputs(
        &mut self,
        delivery: Delivery,
        context: ComposerContextKey,
    ) {
        let remote = delivery.context.is_some();
        self.storage.composer_pending = true;
        let write = self.application.composer.prepare_forget(context, false);
        self.schedule_storage(
            move || {
                let next = write()?;
                let update = next.cleanup_update();
                Ok((next, update))
            },
            move |owner, result| {
                let response = result.map_err(Failure::from).and_then(|(next, update)| {
                    owner.application.composer.install_cleanup(next);
                    owner.response_for(remote, Response::ManageComposerInputs(update))
                });
                let _ = delivery.reply.send(response);
                owner.finish_composer_write();
            },
        );
    }

    fn finish_composer_write(&mut self) {
        self.storage.composer_pending = false;
        while !self.storage.composer_pending {
            let Some(resume) = self.storage.composer_waiters.pop_front() else {
                break;
            };
            resume(self);
        }
        // Execution replies held behind the composer write can now settle.
        self.finish_execution_commands();
        self.resume_user_intents();
        self.observe_submission_queue(false);
        self.signal(crate::local::OwnerEvent::Changes);
    }

    pub(super) fn schedule_storage<T: Send + 'static>(
        &mut self,
        write: impl FnOnce() -> Result<T, Error> + Send + 'static,
        finish: impl FnOnce(&mut Owner, Result<T, Error>) + Send + 'static,
    ) {
        let work: StorageWork = Box::new(move |ready| {
            let result = ready.and_then(|()| write());
            Box::new(move |owner| finish(owner, result))
        });
        // Keep the work intact when the worker is unavailable so the same completion
        // settles the command without publishing an uncommitted change.
        if let Err(mpsc::SendError(work)) = self.storage.send.send(work) {
            work(Err(Failure::new(
                FailureClass::Unavailable,
                "保存服务已停止",
            )
            .into()))(self);
        }
    }

    pub(super) fn save_global_presentation(&mut self, delivery: Delivery, command: Command) {
        let incarnation = self
            .views
            .incarnation(&delivery.view)
            .expect("preference view exists");
        self.queue_presentation(
            command,
            PresentationTarget::View {
                delivery,
                incarnation,
            },
        );
    }

    pub(super) fn save_device_presentation(
        &mut self,
        expected: Revision,
        command: Command,
        saved: impl FnOnce(Result<Revision, Failure>) + Send + 'static,
    ) {
        self.queue_presentation(
            command,
            PresentationTarget::Device {
                expected,
                saved: Box::new(saved),
            },
        );
    }

    fn queue_presentation(&mut self, command: Command, target: PresentationTarget) {
        self.storage
            .presentation_waiters
            .push_back((command, target));
        self.start_next_presentation();
    }

    fn prepare_presentation(
        &mut self,
        command: &Command,
        target: &PresentationTarget,
    ) -> Result<PreparedPresentation, Failure> {
        let (view_defaults, (defaults, response)) = match target {
            PresentationTarget::View {
                delivery,
                incarnation,
            } => {
                if !self.views.is_current(&delivery.view, *incarnation) {
                    return Err(closed_preference_view());
                }
                let remote = delivery.context.is_some();
                if remote && command.traits().requires_revision() {
                    self.check_revision(delivery.context.as_ref())?;
                }
                let (view_defaults, _) = self.with_view(&delivery.view, remote, |application| {
                    application
                        .runtime
                        .serve(Focus::None, Login::Blocks, |core| {
                            core.prepare_presentation(command)
                        })
                })?;
                (
                    Some(view_defaults),
                    self.application.runtime.prepare_presentation(command)?,
                )
            }
            PresentationTarget::Device { expected, .. } => {
                self.check_revision(Some(&ExecutionContext {
                    expected_revision: Some(*expected),
                }))?;
                let prepared =
                    self.application
                        .runtime
                        .serve(Focus::None, Login::Blocks, |core| {
                            core.prepare_presentation(command)
                        })?;
                (None, prepared)
            }
        };
        Ok(PreparedPresentation {
            defaults,
            view_defaults,
            response,
        })
    }

    fn start_next_presentation(&mut self) {
        while !self.storage.presentation_pending {
            let Some((command, target)) = self.storage.presentation_waiters.pop_front() else {
                return;
            };
            let PreparedPresentation {
                defaults,
                view_defaults,
                response,
            } = match self.prepare_presentation(&command, &target) {
                Ok(prepared) => prepared,
                Err(error) => {
                    target.fail(error);
                    continue;
                }
            };
            let shared = command.traits().changes_shared_state();
            let home = self.application.runtime.presentation_home();
            self.storage.presentation_pending = true;
            self.schedule_storage(
                move || {
                    defaults.store(&home)?;
                    Ok(defaults)
                },
                move |owner, result| {
                    owner.storage.presentation_pending = false;
                    if shared {
                        owner.revision.0 = owner.revision.0.wrapping_add(1);
                    }
                    match result {
                        Ok(defaults) => {
                            owner.application.runtime.install_presentation(defaults);
                            owner.finish_presentation(target, view_defaults, response);
                            owner.signal(crate::local::OwnerEvent::Changes);
                        }
                        Err(error) => target.fail(error.into()),
                    }
                    owner.start_next_presentation();
                },
            );
        }
    }

    fn finish_presentation(
        &mut self,
        target: PresentationTarget,
        view_defaults: Option<PresentationDefaults>,
        response: Option<Response>,
    ) {
        match target {
            PresentationTarget::View {
                delivery,
                incarnation,
            } => {
                if !self.views.is_current(&delivery.view, incarnation) {
                    let _ = delivery.reply.send(Err(closed_preference_view()));
                    return;
                }
                let remote = delivery.context.is_some();
                self.with_view(&delivery.view, remote, |application| {
                    application
                        .runtime
                        .install_presentation(view_defaults.expect("prepared view"))
                });
                if let Some(response) = response {
                    let _ = delivery.reply.send(self.response_for(remote, response));
                } else {
                    self.start_list_read(
                        delivery.view,
                        remote,
                        super::list_refresh::ListReply::Preferences,
                        delivery.reply,
                        delivery.history_completion,
                    );
                }
            }
            PresentationTarget::Device { saved, .. } => saved(Ok(self.revision)),
        }
    }
}

impl PresentationTarget {
    fn fail(self, failure: Failure) {
        match self {
            Self::View { delivery, .. } => {
                let _ = delivery.reply.send(Err(failure));
            }
            Self::Device { saved, .. } => saved(Err(failure)),
        }
    }
}

fn closed_preference_view() -> Failure {
    Failure::new(FailureClass::Stale, "设置的来源视图已关闭")
}
