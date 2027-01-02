use velune_agent_runtime::probe::ProbeCancellation;
mod cohub_waiters;
mod cohub_writes;
mod lookup;
mod user_intents;

pub(super) use cohub_waiters::WaitingCohubWrite;
pub(super) use user_intents::WaitingIntent;

use super::{
    CommandReply, CommandRequest, Job, change_feed,
    conversation_history::{HistoryPurpose, StartHistoryRequest, SubmissionContinuation},
    execution::{DeferredCohubComposer, LiveExecution},
    handoff::{BeginHandoffSummaryRequest, HandoffRequirementsRequest},
    owner::Owner,
};
use crate::{ClientViewId, Command, ExecutionContext, Failure, Response};
use std::{sync::mpsc, time::Instant};
use velune_application_api::{
    CommandRoute, CommandTraits, HandoffRoute, HistoryLookup, LiveStart, RuntimeLifecycleAction,
};

// The view, revision context and reply must follow the command across a
// history read, including retries that never start a live execution.
pub(super) struct Delivery {
    pub(super) view: ClientViewId,
    pub(super) context: Option<ExecutionContext>,
    pub(super) reply: CommandReply,
    pub(super) history_completion: mpsc::Sender<Job>,
}

impl Delivery {
    fn history(
        self,
        runtime_id: String,
        id: String,
        purpose: HistoryPurpose,
    ) -> StartHistoryRequest {
        StartHistoryRequest {
            view: self.view,
            context: self.context,
            runtime_id,
            id,
            purpose,
            reply: self.reply.into(),
            completion: self.history_completion,
        }
    }
}

fn configuration_environment(command: &Command) -> Option<&str> {
    match command {
        Command::UpsertAgentRuntime { runtime } => Some(&runtime.id),
        Command::ControlAgentRuntime { runtime_id, .. }
        | Command::ConfigureAgentRuntime { runtime_id, .. }
        | Command::ReconcileAgentRuntimeConfiguration { runtime_id }
        | Command::DeleteAgentRuntime { runtime_id } => Some(runtime_id),
        _ => None,
    }
}

impl Owner {
    pub(super) fn dispatch_command(&mut self, request: CommandRequest) {
        self.dispatch_command_with_composer(request, None);
    }

    pub(super) fn dispatch_command_with_composer(
        &mut self,
        request: CommandRequest,
        first_turn_composer: Option<DeferredCohubComposer>,
    ) {
        if matches!(
            &*request.command,
            Command::CreateConversationWithTurn { .. }
        ) {
            self.start_first_turn(request);
            return;
        }
        let CommandRequest {
            view,
            context,
            command,
            cancellation,
            queued_at,
            history_completion,
            dispatch,
            span,
            reply,
        } = request;
        let dequeued = Instant::now();
        if command.traits().touch_view {
            self.touch_client_view(&view);
        }
        if matches!(&*command, Command::AwaitChanges { .. }) {
            let origin = change_feed::WaitOrigin {
                view,
                context,
                dispatch,
                span,
            };
            self.park_changes(origin, *command, reply);
            return;
        }
        let view = view.into_id();
        if let Command::RedetectRuntimeExecutable { runtime, field } = &*command {
            self.redetect_executable(runtime, *field, reply);
            return;
        }
        if let Some(id) = super::executable_health::saved_harness(&command) {
            let id = id.to_owned();
            let result = self.execute(view, context, *command);
            self.finish_harness_save(id, result, reply);
            return;
        }
        if let Command::ListSubscriptionModels { source } = &*command {
            let catalog = self
                .application
                .runtime
                .subscription_catalog(source.clone());
            self.read_configuration(reply, move || {
                catalog
                    .and_then(|catalog| catalog.read())
                    .map(Response::ListSubscriptionModels)
                    .map_err(Failure::from)
            });
            return;
        }
        if let Command::DiscoverAgentHarnesses { runtime_id } = &*command {
            self.start_harness_discovery(runtime_id, reply);
            return;
        }
        tracing::dispatcher::with_default(&dispatch, || {
            let _entered = span.enter();

            let delivery = Delivery {
                view,
                context,
                reply,
                history_completion,
            };
            self.route_command(
                delivery,
                command,
                cancellation,
                first_turn_composer,
                dequeued - queued_at,
            );
        });
        self.application.runtime.publish_execution();
    }

    fn route_command(
        &mut self,
        delivery: Delivery,
        command: Box<Command>,
        cancellation: Option<ProbeCancellation>,
        first_turn_composer: Option<DeferredCohubComposer>,
        queued: std::time::Duration,
    ) {
        if delivery.context.is_some()
            && matches!(
                &*command,
                Command::ManageComposerInputs {
                    operation: velune_application_api::ComposerInputOperation::BeginSubmission { .. }
                        | velune_application_api::ComposerInputOperation::ResolveSubmission { .. }
                }
            )
        {
            let _ = delivery
                .reply
                .send(Err(Failure::invalid("发送结论由宿主确定")));
            return;
        }
        if self.user_intent_blocked(&command) {
            self.wait_for_user_intent(delivery, command, cancellation, first_turn_composer, queued);
            return;
        }
        let mut delivery = delivery;
        if let Some(id) = super::tracked_submission::tracked_id(&command)
            && !self.track_submission(&mut delivery, &command, id.to_owned())
        {
            return;
        }
        let traits = command.traits();
        self.signal_command(&command, traits.route);
        let elapsed_ms = queued.as_millis() as u64;
        let kind = command.kind();
        if elapsed_ms >= 100 || traits.trace_owner_queue {
            let target = traits.diagnostic_target();
            let conversation = target
                .and_then(|target| target.conversation_id)
                .map(velune_telemetry::diagnostic_id);
            tracing::info!(target: "velune_application", event = "application_command", phase = "owner_queue", command = ?kind,
                runtime_id = target.map(|target| target.runtime_id), logical_conversation_id_sha256 = conversation.as_deref(), item_count = 1u64, elapsed_ms);
        }
        if let Command::ControlAgentRuntime { runtime_id, action } = &*command
            && *action != RuntimeLifecycleAction::Start
        {
            self.stop_environment(delivery, runtime_id, *action, traits);
            return;
        }
        if super::storage::is_presentation(&command)
            && !self.views.presentation_isolated(&delivery.view)
        {
            self.save_global_presentation(delivery, *command);
            return;
        }
        if let Command::ManageComposerInputs {
            operation: velune_application_api::ComposerInputOperation::Forget { context },
        } = &*command
        {
            if delivery.context.is_some()
                && traits.requires_revision()
                && let Err(error) = self.check_revision(delivery.context.as_ref())
            {
                let _ = delivery.reply.send(Err(error));
                return;
            }
            self.forget_composer_inputs(delivery, context.clone());
            return;
        }
        if let Command::FindConversation { conversation_id } = &*command {
            self.start_find_conversation(delivery, conversation_id.clone());
            return;
        }
        match traits.route {
            CommandRoute::Live(route) => {
                let execution = LiveExecution {
                    kind: route.kind,
                    first_turn_composer: first_turn_composer.map(Box::new),
                    runtime_id: route.address.runtime_id.to_owned(),
                    conversation_id: route.address.conversation_id.unwrap_or_default().to_owned(),
                };

                self.dispatch_live(delivery, route.start, execution, command, cancellation);
            }
            CommandRoute::Handoff(route) => match route {
                HandoffRoute::QueueSummary => {
                    self.queue_handoff_summary(
                        delivery.view,
                        delivery.context,
                        *command,
                        delivery.reply,
                        delivery.history_completion,
                    );
                }
                HandoffRoute::BeginSummary {
                    source,
                    target_runtime_id,
                    summary_model,
                    effort,
                } => {
                    self.begin_handoff_summary(BeginHandoffSummaryRequest {
                        source_runtime_id: source.runtime_id.to_owned(),
                        conversation_id: source.conversation_id.to_owned(),
                        target_runtime_id: target_runtime_id.to_owned(),
                        summary_model: summary_model.cloned(),
                        effort: effort.map(str::to_owned),
                        remote: delivery.context.is_some(),
                        reply: delivery.reply,
                        completion: delivery.history_completion,
                    });
                }
                HandoffRoute::ReadSummary(work_id) => {
                    self.read_handoff_summary(
                        work_id.to_owned(),
                        delivery.context.is_some(),
                        delivery.reply,
                    );
                }
                HandoffRoute::CancelSummary(work_id) => {
                    self.cancel_handoff_summary(
                        work_id.to_owned(),
                        delivery.context.is_some(),
                        delivery.reply,
                    );
                }
                HandoffRoute::SendPrepared => {
                    self.send_prepared_handoff(
                        delivery.view,
                        delivery.context,
                        *command,
                        cancellation,
                        delivery.reply,
                        delivery.history_completion,
                    );
                }
                HandoffRoute::ReadRequirements {
                    source,
                    target_runtime_id,
                    request_id,
                } => {
                    self.read_handoff_requirements(HandoffRequirementsRequest {
                        view: delivery.view,
                        context: delivery.context,
                        source_runtime_id: source.runtime_id.to_owned(),
                        conversation_id: source.conversation_id.to_owned(),
                        target_runtime_id: target_runtime_id.to_owned(),
                        request_id: request_id.map(str::to_owned),
                        reply: delivery.reply,
                        completion: delivery.history_completion,
                    });
                }
            },
            CommandRoute::ListRefresh => {
                self.refresh_list_and_executables(
                    delivery.view,
                    delivery.context.is_some(),
                    delivery.reply,
                    delivery.history_completion,
                );
            }
            CommandRoute::ViewRead => {
                self.start_view_read(
                    delivery.view,
                    delivery.context.is_some(),
                    *command,
                    delivery.reply,
                    delivery.history_completion,
                );
            }
            CommandRoute::RuntimeCatalog(target) => {
                self.start_runtime_catalog(
                    delivery.view,
                    delivery.context.is_some(),
                    target,
                    delivery.reply,
                    delivery.history_completion,
                );
            }
            CommandRoute::CloudflareProvisioning => {
                self.start_cloudflare(
                    delivery.view,
                    delivery.context.is_some(),
                    *command,
                    cancellation,
                    delivery.reply,
                );
            }
            CommandRoute::WorkspaceExecution => {
                self.start_workspace_work(
                    delivery.view,
                    delivery.context.is_some(),
                    *command,
                    cancellation,
                    delivery.reply,
                );
            }

            CommandRoute::ReadHistory(address) => self.start_history(delivery.history(
                address.runtime_id.to_owned(),
                address.conversation_id.to_owned(),
                HistoryPurpose::ReadConversation,
            )),
            CommandRoute::ReadHistoryPage {
                address,
                before,
                retain,
            } => self.start_history(delivery.history(
                address.runtime_id.to_owned(),
                address.conversation_id.to_owned(),
                HistoryPurpose::BrowsePage {
                    before: before.map(str::to_owned),
                    retain,
                },
            )),
            CommandRoute::HistoryWithSourceRefresh(lookup) => {
                let schedule_cohub = matches!(&*command, Command::ReadSnapshotUpdate { .. });
                let reads_snapshot =
                    schedule_cohub || matches!(&*command, Command::ReadSnapshot { .. });
                let needs_read = |address: &velune_application_api::ConversationAddress<'_>| {
                    !reads_snapshot
                        || !self
                            .application
                            .runtime
                            .has_published_snapshot(address.runtime_id, address.conversation_id)
                };
                let view = delivery.view.clone();
                let context = delivery.context.clone();
                let completion = delivery.history_completion.clone();
                match lookup {
                    HistoryLookup::Refresh(address) if needs_read(&address) => {
                        self.start_history(delivery.history(
                            address.runtime_id.to_owned(),
                            address.conversation_id.to_owned(),
                            HistoryPurpose::Refresh,
                        ));
                    }
                    HistoryLookup::Retry(Some(address)) if needs_read(&address) => {
                        self.start_history(delivery.history(
                            address.runtime_id.to_owned(),
                            address.conversation_id.to_owned(),
                            HistoryPurpose::Retry(command),
                        ));
                    }
                    HistoryLookup::Refresh(_) | HistoryLookup::Retry(_) => {
                        let result = self.execute(delivery.view, delivery.context, *command);
                        let _ = delivery.reply.send(result);
                    }
                }
                self.schedule_source_refresh(view, context, completion.clone());
                if schedule_cohub {
                    self.schedule_cohub_liveness(completion);
                }
            }
            CommandRoute::Owner {
                submission_conversation_id,
            } => {
                let submission = submission_conversation_id.map(str::to_owned);
                self.dispatch_on_owner(delivery, command, cancellation, submission);
            }
        }
    }

    fn signal_command(&mut self, command: &Command, route: CommandRoute<'_>) {
        let edits_queue = matches!(command, Command::EditSendQueue { .. });
        if matches!(route, CommandRoute::Live(_)) || edits_queue {
            self.application
                .runtime
                .signal_owner(crate::local::OwnerEvent::Sessions);
        }
        if matches!(route, CommandRoute::Handoff(_)) || edits_queue {
            self.signal(crate::local::OwnerEvent::Handoff);
        }
        if matches!(
            command,
            Command::SetConversationHandoff { .. } | Command::TakeoverConversation { .. }
        ) {
            self.signal(crate::local::OwnerEvent::Scheduled);
        }
        match command {
            Command::TakeoverConversation {
                conversation_id, ..
            }
            | Command::SetConversationHandoff {
                conversation_id, ..
            }
            | Command::BeginHandoffSummary {
                conversation_id, ..
            }
            | Command::QueueHandoffSummary {
                conversation_id, ..
            }
            | Command::RetryQueuedHandoffSummary {
                conversation_id, ..
            } => {
                self.application
                    .runtime
                    .supersede_restart_resume(conversation_id);
            }
            _ => {}
        }
    }
    fn stop_environment(
        &mut self,
        delivery: Delivery,
        runtime_id: &str,
        action: RuntimeLifecycleAction,
        traits: CommandTraits<'_>,
    ) {
        let Delivery {
            view,
            context,
            reply,
            ..
        } = delivery;
        let remote = context.is_some();
        let changes = traits.changes_shared_state();
        let prepared = (|| {
            if remote && traits.requires_revision() {
                self.check_revision(context.as_ref())?;
            }
            self.with_view(&view, remote, |application| {
                application.runtime.serve(
                    crate::local::Focus::None,
                    crate::local::Login::Blocks,
                    |core| core.prepare_environment_stop(runtime_id.to_owned(), action),
                )
            })
            .map_err(Failure::from)
        })();
        match prepared {
            Ok(stop) => {
                self.history_reads.invalidate_affected(&traits);
                let completion = self.owner_sender.clone();
                self.application
                    .runtime
                    .enqueue_runtime_reap(Box::new(move || {
                        let stopped = stop();
                        let _ = completion.send(super::Job::ReaperContinuation(Box::new(
                            move |owner| {
                                let cursor = owner.application.runtime.reaping_cursor();
                                let result = owner
                                    .application
                                    .runtime
                                    .finish_environment_stop(stopped)
                                    .map(Response::ControlAgentRuntime)
                                    .map_err(Failure::from);
                                if changes {
                                    owner.revision.0 = owner.revision.0.wrapping_add(1);
                                }
                                let result = result
                                    .and_then(|response| owner.response_for(remote, response));
                                owner.finish_after_reaping(cursor, result, reply);
                                owner.resume_user_intents();
                            },
                        )));
                    }));
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }
    fn dispatch_live(
        &mut self,
        delivery: Delivery,
        start: LiveStart,
        execution: LiveExecution,
        command: Box<Command>,
        cancellation: Option<ProbeCancellation>,
    ) {
        match start {
            LiveStart::Direct => {
                return self.begin_live_command(
                    execution,
                    delivery.view,
                    delivery.context,
                    *command,
                    cancellation,
                    delivery.reply,
                );
            }
            LiveStart::SupersedeRestartThenReadHistory => self
                .application
                .runtime
                .supersede_restart_resume(&execution.conversation_id),
            LiveStart::ReadHistory => {}
        }
        self.start_history(delivery.history(
            execution.runtime_id.clone(),
            execution.conversation_id.clone(),
            HistoryPurpose::Submit(SubmissionContinuation {
                command,
                execution: Some(execution),
                cancellation,
            }),
        ));
    }

    fn dispatch_on_owner(
        &mut self,
        delivery: Delivery,
        command: Box<Command>,
        cancellation: Option<ProbeCancellation>,
        submission_conversation_id: Option<String>,
    ) {
        if let Command::EditSendQueue {
            runtime_id,
            conversation_id,
            operation:
                crate::SendQueueOperation::Resume | crate::SendQueueOperation::RetryUnknown { .. },
            ..
        } = &*command
        {
            self.start_history(delivery.history(
                runtime_id.clone(),
                conversation_id.clone(),
                HistoryPurpose::Submit(SubmissionContinuation {
                    command,
                    execution: None,
                    cancellation,
                }),
            ));
            return;
        }
        if matches!(&*command, Command::DeleteConversation { .. }) {
            self.delete_with_reap_retry(delivery, command);
            return;
        }
        let Delivery {
            view,
            context,
            reply,
            history_completion,
        } = delivery;
        if let Command::OrganizeConversations {
            conversations,
            change,
        } = &*command
            && (matches!(
                change,
                crate::ConversationOrganizationChange::Pin
                    | crate::ConversationOrganizationChange::Unpin
            ) || (matches!(
                change,
                crate::ConversationOrganizationChange::Archive
                    | crate::ConversationOrganizationChange::Unarchive
            ) && conversations
                .iter()
                .any(|item| self.application.runtime.is_cohub_runtime(&item.runtime_id))))
        {
            self.start_organization(
                view,
                context,
                &command,
                (conversations, change),
                reply,
                false,
            );
            return;
        }
        if let Command::RenameConversation {
            runtime_id,
            conversation_id,
            title,
        } = &*command
            && self.application.runtime.is_cohub_runtime(runtime_id)
        {
            self.start_cohub_rename(
                view,
                context,
                &command,
                (runtime_id, conversation_id, title),
                reply,
                false,
            );
            return;
        }
        if let Command::UploadAttachment { name, bytes } = *command {
            self.start_attachment_upload(view, context.is_some(), name, bytes, reply);
            return;
        }
        if matches!(&*command, Command::ForkConversation { .. }) {
            self.start_fork_read(view, context, command, reply, history_completion);
            return;
        }
        let schedule_cohub = matches!(&*command, Command::ReadConversationActivity { .. });
        if matches!(&*command, Command::EditSendQueue { .. }) {
            self.execute_composed_command(view, context, *command, None, reply);
        } else {
            self.application.runtime.submission_cancellation = cancellation
                .zip(submission_conversation_id)
                .map(|(flag, id)| (id, flag));
            let close = matches!(
                &*command,
                Command::CloseSideChat { .. }
                    | Command::DeleteRuntime { .. }
                    | Command::DeleteAgentHarness { .. }
                    | Command::DeleteAgentRuntime { .. }
            )
            .then(|| self.application.runtime.reaping_cursor());
            let result = self.execute(view, context, *command);
            self.application.runtime.submission_cancellation = None;
            if let Some(cursor) = close {
                self.finish_after_reaping(cursor, result, reply);
            } else {
                let _ = reply.send(result);
            }
        }
        if schedule_cohub {
            self.schedule_cohub_liveness(history_completion);
        }
    }

    fn delete_with_reap_retry(&mut self, delivery: Delivery, command: Box<Command>) {
        let Delivery {
            view,
            context,
            reply,
            ..
        } = delivery;
        let Command::DeleteConversation {
            conversation_id, ..
        } = &*command
        else {
            unreachable!("delete command")
        };
        let conversation_id = conversation_id.clone();
        let cursor = self.application.runtime.reaping_cursor();
        let result = self.execute(view.clone(), context.clone(), (*command).clone());
        if result.as_ref().is_err_and(|error| error.code == "busy")
            && !self
                .application
                .runtime
                .pending_reaps_after(cursor)
                .is_empty()
        {
            let context = context.map(|mut context| {
                context.expected_revision = Some(self.revision);
                context
            });
            self.after_reaping(cursor, move |owner, reaped| {
                let cursor = owner.application.runtime.reaping_cursor();
                let result = reaped.and_then(|()| owner.execute(view, context, *command));
                owner.finish_deleted(cursor, result, conversation_id, reply);
            });
        } else {
            self.finish_deleted(cursor, result, conversation_id, reply);
        }
    }
}
