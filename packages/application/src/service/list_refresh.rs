use super::*;
use crate::config::ConversationGroupKey;
use crate::local::{CoreRuntime, SearchProjection, list_refresh::WindowProgress};
use std::collections::BTreeSet;

mod ownership;
use velune_application_api::{
    ConversationListing, ConversationRenameReceipt, FailureClass, OrganizationReceipt,
};

const MAX_LIST_WAITERS: usize = 128;

pub(super) struct PendingListRefresh {
    stage: ListRefreshStage,
    /// The sources this refresh scans or has scanned: runtime id and whether it is
    /// the native archive.
    scans: BTreeSet<(String, bool)>,
    waiters: Vec<ListWaiter>,
    preview: Option<BTreeSet<(ClientViewId, PreviewReply)>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum PreviewReply {
    Archive,
    Search(String),
}

/// What a list waiter is answered with once the history it needs is installed.
pub(super) enum ListReply {
    Configuration,
    ChangedSources(BTreeSet<String>),
    ShowArchived {
        index_generation: u64,
    },
    Preferences,
    PageMore(ConversationGroupKey),
    Search(String),
    Renamed {
        runtime_id: String,
        receipt: ConversationRenameReceipt,
    },
    Organized(OrganizationReceipt),
}

impl ListReply {
    fn preview(&self) -> Option<PreviewReply> {
        match self {
            Self::ShowArchived { .. } => Some(PreviewReply::Archive),
            Self::Search(text) => Some(PreviewReply::Search(text.clone())),
            Self::Configuration
            | Self::ChangedSources(_)
            | Self::Renamed { .. }
            | Self::Organized(_)
            | Self::Preferences
            | Self::PageMore(_) => None,
        }
    }

    fn want(&self) -> ListWant {
        match self {
            Self::Configuration
            | Self::ChangedSources(_)
            | Self::ShowArchived { .. }
            | Self::Renamed { .. }
            | Self::Organized(_) => ListWant::Page,
            Self::Search(_) => ListWant::Search,
            Self::Preferences | Self::PageMore(_) => ListWant::Window,
        }
    }
}

enum ListRefreshStage {
    Reading {
        revision: Revision,
        index_generation: u64,
        valid: bool,
        progress: WindowProgress,
    },
    Projecting {
        revision: Revision,
        index_generation: u64,
        progress: WindowProgress,
    },
    ReadingWindow {
        revision: Revision,
        index_generation: u64,
        progress: WindowProgress,
    },
}

// Keep the former budget of two worker reads plus five synchronous reads.
const INITIAL_WINDOW_ROUNDS: u8 = 2;
const WORKER_WINDOW_ROUNDS: u8 = INITIAL_WINDOW_ROUNDS + 5;

pub(super) struct ListWaiter {
    view: ClientViewId,
    view_created: u64,
    window_generation: u64,
    scans: BTreeSet<(String, bool)>,
    remote: bool,
    kind: ListReply,
    retried: bool,
    allow_preview: bool,
    reply: Option<CommandReply>,
}

impl Owner {
    pub(super) fn schedule_codex_index_warmup(&mut self) {
        let Some(warmup) = self.application.runtime.prepare_codex_index_warmup() else {
            return;
        };
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let _ = std::thread::Builder::new()
            .name("velune-codex-index-warmup".into())
            .spawn(move || tracing::dispatcher::with_default(&dispatch, || warmup.run()));
    }

    pub(super) fn start_list_refresh(
        &mut self,
        view: ClientViewId,
        remote: bool,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        self.start_list_read(view, remote, ListReply::Configuration, reply, completion);
    }

    /// Switches the view between active and archived conversations, or searches
    /// them. The history they need is read on the history worker.
    pub(super) fn start_view_read(
        &mut self,
        view: ClientViewId,
        remote: bool,
        command: Command,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        let kind = match command {
            Command::ShowArchivedConversations { archived } => {
                let shown = self.with_view(&view, remote, |application| {
                    application
                        .runtime
                        .serve(Focus::None, Login::Blocks, |core| {
                            core.show_archived(archived);
                            Ok(())
                        })
                });
                if let Err(error) = shown {
                    let _ = reply.send(Err(Failure::from(error)));
                    return;
                }
                ListReply::ShowArchived {
                    index_generation: self.application.runtime.list_index_generation(),
                }
            }
            Command::SetConversationBrowserPreferences { preferences } => {
                let update = self.with_view(&view, remote, |application| {
                    application
                        .runtime
                        .serve(Focus::None, Login::Blocks, |core| {
                            core.apply_conversation_browser_preferences(preferences)
                        })
                });
                if let Err(error) = update {
                    let _ = reply.send(Err(Failure::from(error)));
                    return;
                }
                ListReply::Preferences
            }
            Command::LoadMoreConversations { group } => {
                let update = self.with_view(&view, remote, |application| {
                    application
                        .runtime
                        .serve(Focus::None, Login::Blocks, |core| {
                            core.add_conversation_page(group)
                        })
                });
                match update {
                    Ok(group) => ListReply::PageMore(group),
                    Err(error) => {
                        let _ = reply.send(Err(Failure::from(error)));
                        return;
                    }
                }
            }
            Command::SearchConversations { text } => {
                if text.trim().is_empty() {
                    let _ = reply.send(Err(Failure::from(crate::Error::invalid(
                        "搜索文字不能为空",
                    ))));
                    return;
                }
                ListReply::Search(text)
            }
            _ => unreachable!("not a view read"),
        };
        self.start_list_read(view, remote, kind, reply, completion);
    }

    pub(super) fn start_list_read(
        &mut self,
        view: ClientViewId,
        remote: bool,
        kind: ListReply,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        let view_created = self.views.incarnation(&view).expect("view was inserted");
        let window_generation = self.with_view(&view, remote, |application| {
            application.runtime.list_window_generation()
        });
        self.request_list_refresh(
            ListWaiter {
                view,
                view_created,
                window_generation,
                scans: BTreeSet::new(),
                remote,
                kind,
                retried: false,
                allow_preview: true,
                reply: Some(reply),
            },
            completion,
        );
    }

    fn request_list_refresh(&mut self, mut waiter: ListWaiter, completion: mpsc::Sender<Job>) {
        if self.list_view_expired(&waiter) {
            self.reply_to_list(waiter, Err(list_view_closed()));
            return;
        }
        if matches!(waiter.kind, ListReply::Configuration) {
            self.application.runtime.refresh_project_origins();
        }
        let request = self.with_view(&waiter.view, waiter.remote, |application| {
            application
                .runtime
                .serve(Focus::None, Login::Allows, |core| {
                    Ok(match &waiter.kind {
                        ListReply::ChangedSources(ids) => {
                            core.prepare_list_refresh_for(ListWant::Page, Some(ids))
                        }
                        _ => core.prepare_list_refresh(waiter.kind.want()),
                    })
                })
        });
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                self.reply_to_list(waiter, Err(Failure::from(error)));
                return;
            }
        };
        let scans = request.scans();
        waiter.scans.clone_from(&scans);
        if let Some(mut pending) = self.pending_list_refresh.take() {
            self.reply_with_preview(&mut waiter, &mut pending.preview);
            // Only the scan stage still plans a window for newly arrived views.
            // A later request can have a different scope even with the same sources.
            if !scans.is_subset(&pending.scans)
                || !matches!(&pending.stage, ListRefreshStage::Reading { progress, .. }
                    if !scans.iter().any(|scan| scan.1 && progress.index.contains_key(scan)))
            {
                if self.deferred_list_waiters.len() < MAX_LIST_WAITERS {
                    waiter.allow_preview = false;
                    self.deferred_list_waiters.push(waiter);
                } else {
                    self.reply_to_list(waiter, Err(list_refresh_busy()));
                }
            } else if pending.waiters.len() < MAX_LIST_WAITERS {
                pending.waiters.push(waiter);
            } else {
                self.reply_to_list(waiter, Err(list_refresh_busy()));
            }
            self.pending_list_refresh = Some(pending);
            return;
        }
        if request.is_empty() {
            self.read_list_windows(vec![waiter], scans, WindowProgress::default(), completion);
            return;
        }
        let job = HistoryJob {
            completion,
            id: self.sequence,
            work: HistoryWork::ListRefresh(request),
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if self.history.index.try_send(job).is_err() {
            self.reply_to_list(waiter, Err(list_refresh_busy()));
            return;
        }
        self.pending_list_refresh = Some(PendingListRefresh {
            stage: ListRefreshStage::Reading {
                revision: self.revision,
                index_generation: self.application.runtime.list_index_generation(),
                valid: true,
                progress: WindowProgress::default(),
            },
            scans,
            waiters: vec![waiter],
            preview: None,
        });
    }

    pub(super) fn finish_list_source(
        &mut self,
        loaded: LoadedHistoryIndex,
        window: mpsc::Sender<Option<ListWindowRead>>,
    ) {
        let Some(mut pending) = self.pending_list_refresh.take() else {
            unreachable!("index source arrived without its list refresh");
        };
        let ListRefreshStage::Reading {
            revision,
            index_generation,
            valid,
            progress,
        } = &mut pending.stage
        else {
            unreachable!("index source arrived after its refresh");
        };
        let source = loaded.runtime_id().to_owned();
        let core = &self.application.runtime;
        *valid &= *revision == self.revision && *index_generation == core.list_index_generation();
        let archive = loaded.is_archive();
        let preview = loaded.is_preview();
        let installed = (*valid)
            .then(|| core.install_list_source(loaded).ok())
            .flatten();
        if preview {
            if installed.is_some() {
                *index_generation = core.list_index_generation();
                pending.preview.get_or_insert_with(BTreeSet::new);
                for waiter in &mut pending.waiters {
                    self.reply_with_preview(waiter, &mut pending.preview);
                }
            }
            self.pending_list_refresh = Some(pending);
            let _ = window.send(None);
            return;
        }
        let work = if let Some(failure) = installed {
            if archive {
                self.install_view_archives(&pending.waiters, &source);
            }
            progress.index.insert((source.clone(), archive), failure);
            *index_generation = self.application.runtime.list_index_generation();
            let work = if archive {
                None
            } else {
                self.list_window_for_waiters(&pending.waiters, Some(&source), progress)
            };
            if work.is_none() {
                self.list_feed.advance();
            }
            work
        } else {
            *valid = false;
            None
        };
        self.pending_list_refresh = Some(pending);
        let _ = window.send(work);
    }

    pub(super) fn finish_list_source_window(&mut self, loaded: LoadedListWindow) {
        let Some(PendingListRefresh {
            stage:
                ListRefreshStage::Reading {
                    revision,
                    index_generation,
                    valid: true,
                    progress,
                },
            ..
        }) = &mut self.pending_list_refresh
        else {
            return;
        };
        let core = &self.application.runtime;
        if *revision == self.revision && *index_generation == core.list_index_generation() {
            progress.observe(&loaded);
            self.publish_list_window(loaded);
        }
    }

    /// A directory change can wake subscribers before its summaries are ready.
    /// Publish the rows themselves whether they were read for one source or
    /// selected from the merged directory.
    fn publish_list_window(&mut self, loaded: LoadedListWindow) -> bool {
        let complete = self.application.runtime.install_list_window(loaded);
        self.list_feed.advance();
        complete
    }

    pub(super) fn finish_list_refresh(&mut self, completion: mpsc::Sender<Job>) {
        let Some(PendingListRefresh {
            stage:
                ListRefreshStage::Reading {
                    revision,
                    index_generation,
                    valid,
                    progress,
                },
            scans,
            waiters,
            ..
        }) = self.pending_list_refresh.take()
        else {
            unreachable!("history worker returned the pending list scan");
        };
        if valid
            && revision == self.revision
            && index_generation == self.application.runtime.list_index_generation()
        {
            self.application.runtime.finish_list_sources();
            self.application.runtime.mark_turn_failures_stale();
            self.read_list_windows(waiters, scans, progress, completion);
            return;
        }
        self.retry_list_waiters(waiters, completion);
    }

    fn retry_list_waiters(&mut self, waiters: Vec<ListWaiter>, completion: mpsc::Sender<Job>) {
        for mut waiter in waiters.into_iter().filter(|waiter| waiter.reply.is_some()) {
            let result = if self.list_view_expired(&waiter) {
                Err(list_view_closed())
            } else if !waiter.retried {
                waiter.retried = true;
                waiter.allow_preview = false;
                self.request_list_refresh(waiter, completion.clone());
                continue;
            } else {
                self.read_cached_list(&waiter)
            };
            self.reply_to_list(waiter, result);
        }
        self.restart_deferred_list_waiters(completion);
    }

    /// Requests that needed more than the refresh they met are asked for again once
    /// it is over.
    fn restart_deferred_list_waiters(&mut self, completion: mpsc::Sender<Job>) {
        for waiter in std::mem::take(&mut self.deferred_list_waiters) {
            self.request_list_refresh(waiter, completion.clone());
        }
    }

    fn read_list_windows(
        &mut self,
        waiters: Vec<ListWaiter>,
        scans: BTreeSet<(String, bool)>,
        mut progress: WindowProgress,
        completion: mpsc::Sender<Job>,
    ) {
        if progress.round < WORKER_WINDOW_ROUNDS
            && let Some(window) = self.list_window_for_waiters(&waiters, None, &mut progress)
        {
            let job = HistoryJob {
                completion: completion.clone(),
                id: self.sequence,
                work: HistoryWork::ListWindow(window),
                queued_at: Instant::now(),
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::current(),
            };
            if self.history.foreground.send(job).is_ok() {
                self.pending_list_refresh = Some(PendingListRefresh {
                    stage: ListRefreshStage::ReadingWindow {
                        revision: self.revision,
                        index_generation: self.application.runtime.list_index_generation(),
                        progress,
                    },
                    scans,
                    waiters,
                    preview: None,
                });
                return;
            }
        }
        let view = waiters
            .iter()
            .find(|waiter| {
                matches!(waiter.kind, ListReply::Search(_)) && !self.list_view_expired(waiter)
            })
            .map(|waiter| (waiter.view.clone(), waiter.remote));
        if let Some((view, remote)) = view
            && let Some(work) = self.with_view(&view, remote, |application| {
                application.runtime.prepare_search_projection()
            })
        {
            self.pending_list_refresh = Some(PendingListRefresh {
                stage: ListRefreshStage::Projecting {
                    revision: self.revision,
                    index_generation: self.application.runtime.list_index_generation(),
                    progress,
                },
                scans,
                waiters,
                preview: None,
            });
            Self::queue_list_projection(work, completion);
            return;
        }
        self.finish_list_replies(waiters, progress, completion);
    }

    fn queue_list_projection(work: SearchProjection, completion: mpsc::Sender<Job>) {
        let sender = completion.clone();
        let _ = sender.send(Job::ListProjection(Box::new(move |owner| {
            owner.advance_list_projection(work, completion);
        })));
    }

    fn advance_list_projection(
        &mut self,
        mut work: SearchProjection,
        completion: mpsc::Sender<Job>,
    ) {
        #[cfg(test)]
        if let Some(on_projection) = self.on_list_projection.take() {
            on_projection(self);
        }
        let Some(pending) = self.pending_list_refresh.take() else {
            return;
        };
        let ListRefreshStage::Projecting {
            revision,
            index_generation,
            progress,
        } = pending.stage
        else {
            unreachable!("list projection completed outside its refresh");
        };
        if revision != self.revision
            || index_generation != self.application.runtime.list_index_generation()
        {
            self.retry_list_waiters(pending.waiters, completion);
        } else if self.application.runtime.warm_search_projection(&mut work) {
            self.finish_list_replies(pending.waiters, progress, completion);
        } else {
            self.pending_list_refresh = Some(PendingListRefresh {
                stage: ListRefreshStage::Projecting {
                    revision,
                    index_generation,
                    progress,
                },
                ..pending
            });
            Self::queue_list_projection(work, completion);
        }
    }

    pub(super) fn finish_list_window(
        &mut self,
        loaded: LoadedListWindow,
        completion: mpsc::Sender<Job>,
    ) {
        let Some(PendingListRefresh {
            stage:
                ListRefreshStage::ReadingWindow {
                    revision,
                    index_generation,
                    mut progress,
                },
            scans,
            waiters,
            ..
        }) = self.pending_list_refresh.take()
        else {
            unreachable!("history worker returned the pending list window");
        };
        if revision == self.revision
            && index_generation == self.application.runtime.list_index_generation()
        {
            progress.observe(&loaded);
            let complete = self.publish_list_window(loaded);
            progress.round = if complete || progress.round < INITIAL_WINDOW_ROUNDS {
                progress.round + 1
            } else {
                WORKER_WINDOW_ROUNDS
            };
            self.read_list_windows(waiters, scans, progress, completion);
        } else {
            self.retry_list_waiters(waiters, completion);
        }
    }

    fn list_view_expired(&self, waiter: &ListWaiter) -> bool {
        !self.views.is_current(&waiter.view, waiter.view_created)
    }

    fn reply_with_preview(
        &mut self,
        waiter: &mut ListWaiter,
        preview: &mut Option<BTreeSet<(ClientViewId, PreviewReply)>>,
    ) {
        // The local UI follows a pending reply. Paired clients currently read once.
        if waiter.remote || !waiter.allow_preview {
            return;
        }
        let (Some(available), Some(kind), Some(_)) =
            (&mut *preview, waiter.kind.preview(), &waiter.reply)
        else {
            return;
        };
        let key = (waiter.view.clone(), kind);
        if available.contains(&key) || self.list_view_expired(waiter) {
            return;
        }
        let Ok(response) = self.read_refreshed_list(waiter, &[]) else {
            return;
        };
        let usable = match &response.response {
            Response::ShowArchivedConversations(snapshot) => !snapshot.conversations.is_empty(),
            Response::SearchConversations(_) => true,
            _ => false,
        };
        if usable && let Some(reply) = waiter.reply.take() {
            available.insert(key);
            let _ = reply.send(Ok(response));
        }
    }

    fn reply_to_list(&mut self, waiter: ListWaiter, result: Result<ApplicationReply, Failure>) {
        let Some(reply) = waiter.reply else { return };
        let result = match (result, waiter.kind) {
            (Err(failure), ListReply::Renamed { mut receipt, .. }) => {
                receipt.listing = ConversationListing::Failed { failure };
                self.response_for(waiter.remote, Response::RenameConversation(receipt))
            }
            (Err(failure), ListReply::Organized(mut receipt)) => {
                receipt.listing = ConversationListing::Failed { failure };
                self.response_for(waiter.remote, Response::OrganizeConversations(receipt))
            }
            (result, _) => result,
        };
        let _ = reply.send(result);
    }

    fn read_refreshed_list(
        &mut self,
        waiter: &ListWaiter,
        failures: &[crate::HistoryFailure],
    ) -> Result<ApplicationReply, Failure> {
        if let ListReply::Search(text) = &waiter.kind {
            let response = self.with_view(&waiter.view, waiter.remote, |application| {
                application
                    .runtime
                    .serve(Focus::None, Login::Allows, |core| {
                        let result = core.search_installed(text, failures)?;
                        Ok(Response::SearchConversations(result))
                    })
            })?;
            return self.response_for(waiter.remote, response);
        }
        let (login, read): (
            _,
            fn(&mut CoreRuntime, &ListReply) -> Result<Response, crate::Error>,
        ) = match waiter.kind {
            ListReply::Configuration | ListReply::ChangedSources(_) => {
                (Login::Allows, |core, _| {
                    Ok(Response::ReadConfiguration(core.list_refreshed()))
                })
            }
            ListReply::ShowArchived { .. } => (Login::Blocks, |core, _| {
                Ok(Response::ShowArchivedConversations(core.list_refreshed()))
            }),
            ListReply::Preferences => (Login::Blocks, |core, _| {
                Ok(Response::SetConversationBrowserPreferences(
                    core.list_installed_window(),
                ))
            }),
            ListReply::PageMore(_) => (Login::Blocks, |core, _| {
                Ok(Response::LoadMoreConversations(
                    core.list_installed_window(),
                ))
            }),
            ListReply::Search(_) => unreachable!(),
            ListReply::Renamed { .. } => (Login::Allows, |core, kind| {
                let ListReply::Renamed {
                    runtime_id,
                    receipt,
                } = kind
                else {
                    unreachable!("rename reply");
                };
                let mut receipt = receipt.clone();
                receipt.listing = crate::local::conversation_listing(
                    Ok(core.list_refreshed()),
                    [runtime_id.as_str()],
                );
                Ok(Response::RenameConversation(receipt))
            }),
            ListReply::Organized(_) => (Login::Allows, |core, kind| {
                let ListReply::Organized(receipt) = kind else {
                    unreachable!("organization reply");
                };
                let mut receipt = receipt.clone();
                receipt.listing = crate::local::conversation_listing(
                    Ok(core.list_refreshed()),
                    receipt.items.iter().map(|item| item.runtime_id.as_str()),
                );
                Ok(Response::OrganizeConversations(receipt))
            }),
        };
        let response = self.with_view(&waiter.view, waiter.remote, |application| {
            application.runtime.serve(Focus::None, login, |core| {
                let response = read(core, &waiter.kind)?;
                Ok(response)
            })
        })?;
        self.response_for(waiter.remote, response)
    }

    fn read_cached_list(&mut self, waiter: &ListWaiter) -> Result<ApplicationReply, Failure> {
        let snapshot = self.with_view(&waiter.view, waiter.remote, |application| {
            application
                .runtime
                .serve(Focus::None, Login::Allows, |core| {
                    let snapshot = (matches!(waiter.kind, ListReply::Configuration)
                        && !core.shows_archived()
                        && core.list_scan_settled())
                    .then(|| core.list_refreshed());
                    Ok(snapshot)
                })
        })?;
        let Some(snapshot) = snapshot else {
            let mut failure =
                Failure::new(FailureClass::Stale, "读取期间会话列表已改变，请刷新后重试");
            failure.current_revision = Some(self.revision);
            return Err(failure);
        };
        self.response_for(waiter.remote, Response::ReadConfiguration(snapshot))
    }
}

fn list_view_closed() -> Failure {
    Failure::new(FailureClass::Stale, "列表请求的视图已关闭")
}

fn list_refresh_busy() -> Failure {
    Failure::new(FailureClass::Unavailable, "会话列表读取繁忙，请稍后重试")
}
