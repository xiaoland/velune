use super::*;
use crate::local::{Focus, Login};
use crate::service::list_refresh::ListReply;

impl Owner {
    pub(super) fn start_cohub_rename(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: &Command,
        rename: (&str, &str, &str),
        reply: CommandReply,
        resuming: bool,
    ) {
        let (runtime_id, conversation_id, title) = rename;
        let traits = command.traits();
        if context.is_some()
            && traits.requires_revision()
            && let Err(error) = self.check_revision(context.as_ref())
        {
            let _ = reply.send(Err(error));
            return;
        }
        let remote = context.is_some();
        let work = self.with_view(&view, remote, |application| {
            application.runtime.serve(
                Focus::Existing(conversation_id.into()),
                Login::Blocks,
                |core| core.prepare_cohub_rename(runtime_id, conversation_id, title),
            )
        });
        let work = match work {
            Ok(Some(work)) => work,
            Ok(None) => {
                let _ = reply.send(self.execute(view, context, command.clone()));
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error.into()));
                return;
            }
        };
        let id = work.id().to_owned();
        let ids = std::collections::BTreeSet::from([id.clone()]);
        if self.cohub_write_blocked(&ids, resuming) {
            self.wait_for_cohub_write(ids, view, context, command.clone(), reply);
            return;
        }
        self.history_reads.cohub_writes.insert(id.clone());
        self.history_reads.invalidate_affected(&traits);
        let view_created = self
            .views
            .incarnation(&view)
            .expect("rename view is reserved");
        let conversation_id = conversation_id.to_owned();
        self.schedule_history_task(Box::new(move |admitted| {
            let result = admitted.map(|()| work.run());
            Box::new(move |owner| {
                owner.history_reads.cohub_writes.remove(&id);
                let result = match result {
                    Ok(result) => result,
                    Err(failure) => {
                        let _ = reply.send(Err(failure));
                        return;
                    }
                };
                owner
                    .history_reads
                    .invalidate_written(|affected| affected == id || affected == conversation_id);
                let current = owner.views.is_current(&view, view_created);
                let (receipt, refresh) = if current {
                    owner.with_view(&view, remote, |application| {
                        application.runtime.finish_cohub_rename(result)
                    })
                } else {
                    owner.application.runtime.finish_cohub_rename(result)
                };
                owner.revision.0 = owner.revision.0.wrapping_add(1);
                if let Some(runtime_id) = refresh
                    && current
                {
                    owner.start_list_read(
                        view,
                        remote,
                        ListReply::Renamed {
                            runtime_id,
                            receipt,
                        },
                        reply,
                        owner.owner_sender.clone(),
                    );
                    return;
                }
                let result = owner.response_for(remote, Response::RenameConversation(receipt));
                let _ = reply.send(result);
            })
        }));
    }
}

use crate::{
    ConversationOrganizationChange, ConversationReference,
    local::{CoreRuntime, OrganizationStep},
};

struct OrganizationDelivery {
    view: ClientViewId,
    view_created: u64,
    remote: bool,
    ids: std::collections::BTreeSet<String>,
    reply: CommandReply,
}

impl OrganizationDelivery {
    fn install<T>(&self, owner: &mut Owner, install: impl FnOnce(&mut CoreRuntime) -> T) -> T {
        if owner.views.is_current(&self.view, self.view_created) {
            owner.with_view(&self.view, self.remote, |app| install(&mut app.runtime))
        } else {
            install(&mut owner.application.runtime)
        }
    }
}

impl Owner {
    pub(super) fn start_organization(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: &Command,
        organization: (&[ConversationReference], &ConversationOrganizationChange),
        reply: CommandReply,
        resuming: bool,
    ) {
        let (references, change) = organization;
        let traits = command.traits();
        if context.is_some()
            && traits.requires_revision()
            && let Err(error) = self.check_revision(context.as_ref())
        {
            let _ = reply.send(Err(error));
            return;
        }
        let remote = context.is_some();
        let ids: std::collections::BTreeSet<_> = references
            .iter()
            .map(|item| item.conversation_id.clone())
            .collect();
        if self.cohub_write_blocked(&ids, resuming) {
            self.wait_for_cohub_write(ids, view, context, command.clone(), reply);
            return;
        }
        self.history_reads.cohub_writes.extend(ids.iter().cloned());
        self.history_reads.invalidate_affected(&traits);
        let view_created = self
            .views
            .incarnation(&view)
            .expect("organization view is reserved");
        let delivery = OrganizationDelivery {
            view,
            remote,
            view_created,
            ids,
            reply,
        };
        if matches!(
            change,
            ConversationOrganizationChange::Pin | ConversationOrganizationChange::Unpin
        ) {
            let step = delivery.install(self, |core| {
                core.serve(Focus::None, Login::Blocks, |core| {
                    core.begin_organization_batch(references, change, None)
                })
            });
            self.advance_organization(delivery, step.map_err(Failure::from));
            return;
        }
        let lookups = delivery.install(self, |core| {
            core.serve(Focus::None, Login::Blocks, |core| {
                core.prepare_cohub_archive_lookups(references)
            })
        });
        let lookups = match lookups {
            Ok(lookups) => lookups,
            Err(error) => {
                self.advance_organization(delivery, Err(error.into()));
                return;
            }
        };
        let references = references.to_vec();
        let change = change.clone();
        self.schedule_history_task(Box::new(move |available| {
            let sources = available.and_then(|()| lookups.load().map_err(Failure::from));
            Box::new(move |owner| {
                let step = sources.and_then(|sources| {
                    delivery
                        .install(owner, |core| {
                            core.begin_organization_batch(&references, &change, Some(sources))
                        })
                        .map_err(Failure::from)
                });
                owner.advance_organization(delivery, step);
            })
        }));
    }

    fn advance_organization(
        &mut self,
        delivery: OrganizationDelivery,
        step: Result<OrganizationStep, Failure>,
    ) {
        match step {
            Ok(OrganizationStep::Pin(pending, work)) => {
                self.schedule_history_task(Box::new(move |available| {
                    let result = available
                        .map_err(crate::Error::from)
                        .and_then(|()| work.run());
                    Box::new(move |owner| {
                        let step =
                            delivery.install(owner, |core| core.resume_pin_batch(*pending, result));
                        owner.advance_organization(delivery, Ok(step));
                    })
                }));
            }
            Ok(OrganizationStep::Write(pending, work)) => {
                self.schedule_history_task(Box::new(move |available| {
                    let result = available.map(|()| work.run()).map_err(crate::Error::from);
                    Box::new(move |owner| {
                        let step = Ok(delivery.install(owner, |core| {
                            core.resume_cohub_archive_batch(*pending, result)
                        }));
                        owner.advance_organization(delivery, step);
                    })
                }));
            }
            finished => {
                self.history_reads
                    .invalidate_written(|id| delivery.ids.contains(id));
                self.history_reads
                    .cohub_writes
                    .retain(|id| !delivery.ids.contains(id));
                let receipt = match finished {
                    Ok(OrganizationStep::Complete(receipt)) => receipt,
                    Ok(OrganizationStep::Write(..) | OrganizationStep::Pin(..)) => unreachable!(),
                    Err(failure) => {
                        let _ = delivery.reply.send(Err(failure));
                        return;
                    }
                };
                self.revision.0 = self.revision.0.wrapping_add(1);
                if matches!(
                    receipt.listing,
                    velune_application_api::ConversationListing::NotAttempted
                ) && self.views.is_current(&delivery.view, delivery.view_created)
                {
                    self.start_list_read(
                        delivery.view,
                        delivery.remote,
                        ListReply::Organized(receipt),
                        delivery.reply,
                        self.owner_sender.clone(),
                    );
                    return;
                }
                let result =
                    self.response_for(delivery.remote, Response::OrganizeConversations(receipt));
                let _ = delivery.reply.send(result);
            }
        }
    }
}
